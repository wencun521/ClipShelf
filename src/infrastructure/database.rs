//! SQLite 存储线程：进程内唯一写入路径。
//!
//! 主线程只通过 `Command` 与这里通信，连接不出线程。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::domain::service::{FILES_DOMAIN, IMAGE_DOMAIN, bytes_hash, content_hash, files_content, is_recordable};
use crate::domain::{HistoryItem, ItemKind};
use crate::infrastructure::config;

mod backup;
pub use backup::PreparedRestore;

pub const DEFAULT_CAPACITY: i64 = 1_000;
pub const RETENTION_SETTING: &str = "retention_days";
pub const RETENTION_OPTIONS: [(i64, &str); 4] =
    [(0, "不限"), (7, "7 天"), (30, "30 天"), (90, "90 天")];
const SCHEMA_VERSION: i64 = 7;

/// 图片记录或文件预览需要的图片数据。
pub struct ImagePayload {
    /// 原图 PNG 字节。
    pub png: Vec<u8>,
    /// 列表用的缩略图 PNG 字节。
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 一次入库请求的完整内容。
pub enum NewItem {
    Text(String),
    Files {
        paths: Vec<String>,
        /// 文件里有图片时顺带保存的预览，用于列表缩略图与详情。
        preview: Option<ImagePayload>,
        /// 路径对应文件的总字节数，目录按 0 计。
        byte_size: u64,
    },
    Image(ImagePayload),
}

/// 历史列表的筛选范围，`All` 不附加条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Images,
    Files,
    Favorites,
    Pinned,
}

impl Scope {
    /// 列表和搜索共用的 WHERE 片段；`All` 返回空串。
    fn where_clause(self) -> String {
        match self {
            Self::All => String::new(),
            Self::Images => format!("kind = {}", ItemKind::Image.code()),
            Self::Files => format!("kind = {}", ItemKind::Files.code()),
            Self::Favorites => "is_favorite = 1".to_string(),
            Self::Pinned => "is_pinned = 1".to_string(),
        }
    }
}

/// 各筛选范围对应的记录条数，用于标签上的计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub total: i64,
    pub pinned: i64,
    pub images: i64,
    pub files: i64,
    pub favorites: i64,
}

pub enum Command {
    Upsert {
        item: NewItem,
        source_exe: Option<String>,
        reply: Sender<Reply>,
    },
    List {
        offset: u32,
        limit: u32,
        scope: Scope,
        reply: Sender<Reply>,
    },
    Search {
        query: String,
        offset: u32,
        limit: u32,
        scope: Scope,
        reply: Sender<Reply>,
    },
    Get {
        id: i64,
        reply: Sender<Reply>,
    },
    SetPinned {
        id: i64,
        pinned: bool,
        reply: Sender<Reply>,
    },
    SetFavorite {
        id: i64,
        favorite: bool,
        reply: Sender<Reply>,
    },
    SetPhraseName {
        id: i64,
        name: String,
        reply: Sender<Reply>,
    },
    Delete {
        id: i64,
        reply: Sender<Reply>,
    },
    Clear {
        include_pinned: bool,
        reply: Sender<Reply>,
    },
    Trim {
        reply: Sender<Reply>,
    },
    TrimExpired {
        reply: Sender<Reply>,
    },
    SetRetention {
        days: i64,
        reply: Sender<Reply>,
    },
    Count {
        reply: Sender<Reply>,
    },
    Counts {
        reply: Sender<Reply>,
    },
    Setting {
        key: String,
        reply: Sender<Reply>,
    },
    SetSetting {
        key: String,
        value: String,
        reply: Sender<Reply>,
    },
    ExcludedApps {
        reply: Sender<Reply>,
    },
    SetAppExcluded {
        path: String,
        excluded: bool,
        reply: Sender<Reply>,
    },
    ExportBackup {
        target: PathBuf,
        reply: Sender<Reply>,
    },
    PrepareRestore {
        source: PathBuf,
        reply: Sender<Reply>,
    },
    RestoreBackup {
        backup: PreparedRestore,
        reply: Sender<Reply>,
    },
    /// 把现有数据库迁移到 `target` 并立即切换，成功后旧文件被删除。
    MoveDatabase {
        target: PathBuf,
        reply: Sender<Reply>,
    },
    Shutdown,
}

pub enum Reply {
    Upserted {
        item: HistoryItem,
        is_new: bool,
        evicted: usize,
    },
    ExcludedSource,
    Items {
        items: Vec<HistoryItem>,
        total: i64,
    },
    Item(Option<HistoryItem>),
    Done {
        affected: usize,
    },
    Count(i64),
    Counts(Stats),
    Setting(Option<String>),
    ExcludedApps(Vec<String>),
    RestoreReady(PreparedRestore),
    Restored { previous_backup: PathBuf },
    Error(String),
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // 读取与写入并存时更稳；返回值为实际生效的 journal mode。
    let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    migrate(&conn)?;
    Ok(conn)
}

/// 存储线程入口：持有连接，顺序执行命令，直到收到 `Shutdown` 或发送端断开。
///
/// `path` 是当前数据库位置；迁移成功后随之更新，供下一次迁移使用。
pub fn run(conn: Connection, mut path: PathBuf, rx: Receiver<Command>) {
    let mut conn = Some(conn);
    macro_rules! db {
        () => {
            conn.as_ref().expect("数据库连接")
        };
    }
    while let Ok(command) = rx.recv() {
        match command {
            Command::Upsert {
                item,
                source_exe,
                reply,
            } => {
                respond(
                    reply,
                    upsert(conn.as_mut().expect("数据库连接"), item, source_exe.as_deref()),
                );
            }
            Command::List {
                offset,
                limit,
                scope,
                reply,
            } => {
                respond(reply, list(db!(), offset, limit, scope));
            }
            Command::Search {
                query,
                offset,
                limit,
                scope,
                reply,
            } => {
                respond(reply, search(db!(), &query, offset, limit, scope));
            }
            Command::Get { id, reply } => {
                respond(reply, get(db!(), id).map(Reply::Item));
            }
            Command::SetPinned { id, pinned, reply } => {
                respond(
                    reply,
                    set_pinned(db!(), id, pinned).map(|affected| Reply::Done { affected }),
                );
            }
            Command::SetFavorite {
                id,
                favorite,
                reply,
            } => {
                respond(
                    reply,
                    set_favorite(db!(), id, favorite).map(|affected| Reply::Done { affected }),
                );
            }
            Command::SetPhraseName { id, name, reply } => {
                respond(
                    reply,
                    set_phrase_name(db!(), id, &name).map(|affected| Reply::Done { affected }),
                );
            }
            Command::Delete { id, reply } => {
                respond(
                    reply,
                    delete(db!(), id).map(|affected| Reply::Done { affected }),
                );
            }
            Command::Clear {
                include_pinned,
                reply,
            } => {
                respond(
                    reply,
                    clear(db!(), include_pinned).map(|affected| Reply::Done { affected }),
                );
            }
            Command::Trim { reply } => {
                respond(
                    reply,
                    trim(db!()).map(|affected| Reply::Done { affected }),
                );
            }
            Command::TrimExpired { reply } => {
                respond(
                    reply,
                    trim_expired(db!()).map(|affected| Reply::Done { affected }),
                );
            }
            Command::SetRetention { days, reply } => {
                let conn = conn.as_mut().expect("数据库连接");
                respond(reply, set_retention(conn, days).map(|affected| Reply::Done { affected }));
            }
            Command::Count { reply } => {
                respond(reply, count(db!()).map(Reply::Count));
            }
            Command::Counts { reply } => {
                respond(reply, counts(db!()).map(Reply::Counts));
            }
            Command::Setting { key, reply } => {
                respond(reply, get_setting(db!(), &key).map(Reply::Setting));
            }
            Command::SetSetting { key, value, reply } => {
                respond(
                    reply,
                    set_setting(db!(), &key, &value).map(|()| Reply::Done { affected: 1 }),
                );
            }
            Command::ExcludedApps { reply } => {
                respond(reply, excluded_apps(db!()).map(Reply::ExcludedApps));
            }
            Command::SetAppExcluded {
                path,
                excluded,
                reply,
            } => {
                respond(
                    reply,
                    set_app_excluded(db!(), &path, excluded).map(Reply::ExcludedApps),
                );
            }
            Command::ExportBackup { target, reply } => {
                respond(
                    reply,
                    backup::export(db!(), &target).map(|()| Reply::Done { affected: 1 }),
                );
            }
            Command::PrepareRestore { source, reply } => {
                respond(reply, backup::prepare_restore(source, &path).map(Reply::RestoreReady));
            }
            Command::RestoreBackup { backup, reply } => {
                respond(
                    reply,
                    backup::restore(backup, &path)
                        .map(|previous_backup| Reply::Restored { previous_backup }),
                );
            }
            Command::MoveDatabase { target, reply } => {
                let current = conn.take().expect("数据库连接");
                let from = path.clone();
                match relocate(current, &from, &target, config::set_database_path) {
                    Ok(new_conn) => {
                        conn = Some(new_conn);
                        path = target;
                        respond(reply, Ok(Reply::Done { affected: 1 }));
                    }
                    Err((Some(old), err)) => {
                        conn = Some(old);
                        respond(reply, Err(err));
                    }
                    Err((None, err)) => {
                        // 新位置与原位置都无法打开：存储线程停止，调用方会收到“存储线程已停止”。
                        respond(reply, Err(err));
                        break;
                    }
                }
            }
            Command::Shutdown => break,
        }
    }
}

/// 把 `conn` 复制到 `target`，保存位置后在新位置打开；失败时尽量保留原连接。
///
/// `save` 负责持久化位置，便于测试替换成不写磁盘的实现。
fn relocate(
    conn: Connection,
    from: &Path,
    target: &Path,
    mut save: impl FnMut(&Path) -> Result<(), String>,
) -> Result<Connection, (Option<Connection>, String)> {
    if path_is_overridden() {
        return Err((
            Some(conn),
            "数据库位置由 CLIPBOARD_HISTORY_DB 指定，不能在设置页修改".into(),
        ));
    }
    if from == target {
        return Err((Some(conn), "数据库已经在该位置".into()));
    }
    if target.exists() {
        return Err((
            Some(conn),
            format!("{} 已存在，请换一个文件夹", target.display()),
        ));
    }
    if let Some(parent) = target.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Err((Some(conn), format!("无法创建目录：{err}")));
    }
    if let Err(err) = copy_database(&conn, target) {
        let _ = std::fs::remove_file(target);
        return Err((Some(conn), err));
    }
    if let Err(err) = save(target) {
        let _ = std::fs::remove_file(target);
        return Err((Some(conn), format!("无法保存位置设置：{err}")));
    }
    drop(conn);
    match open(target) {
        Ok(new_conn) => {
            remove_database_files(from);
            Ok(new_conn)
        }
        Err(err) => {
            // 新库打不开时回到原位置，避免应用失去存储。
            let _ = save(from);
            remove_database_files(target);
            match open(from) {
                Ok(old) => Err((Some(old), format!("无法打开新位置：{err}"))),
                Err(reopen) => Err((
                    None,
                    format!("无法打开新位置（{err}），原数据库也无法重新打开：{reopen}"),
                )),
            }
        }
    }
}

/// 合并 WAL 后复制到新文件；`target` 必须不存在。
fn copy_database(conn: &Connection, target: &Path) -> Result<(), String> {
    let _: i64 = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .map_err(to_msg)?;
    vacuum_into(conn, target)
}

fn vacuum_into(conn: &Connection, target: &Path) -> Result<(), String> {
    let target_text = target
        .to_str()
        .ok_or_else(|| "目标路径不是有效的 Unicode".to_string())?;
    conn.execute("VACUUM INTO ?1", params![target_text])
        .map_err(to_msg)?;
    Ok(())
}

fn remove_database_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_os_string();
        side.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(side));
    }
}

fn respond(reply: Sender<Reply>, result: Result<Reply, String>) {
    let _ = reply.send(result.unwrap_or_else(Reply::Error));
}

fn to_msg(err: rusqlite::Error) -> String {
    err.to_string()
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let mut version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS history_items (
                 id              INTEGER PRIMARY KEY,
                 kind            INTEGER NOT NULL DEFAULT 0,
                 content         TEXT NOT NULL,
                 content_hash    TEXT NOT NULL UNIQUE,
                 image_png       BLOB,
                 thumb_png       BLOB,
                 image_width     INTEGER NOT NULL DEFAULT 0,
                 image_height    INTEGER NOT NULL DEFAULT 0,
                 byte_size       INTEGER NOT NULL DEFAULT 0,
                 created_at      INTEGER NOT NULL,
                 last_copied_at  INTEGER NOT NULL,
                 copy_count      INTEGER NOT NULL DEFAULT 1 CHECK (copy_count >= 1),
                 is_pinned       INTEGER NOT NULL DEFAULT 0 CHECK (is_pinned IN (0, 1)),
                 is_favorite     INTEGER NOT NULL DEFAULT 0 CHECK (is_favorite IN (0, 1))
             );
             CREATE INDEX IF NOT EXISTS idx_history_items_last_copied
                 ON history_items(is_pinned, last_copied_at DESC);
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             INSERT OR IGNORE INTO settings(key, value) VALUES ('capacity', '1000');
             PRAGMA user_version = 4;
             COMMIT;",
        )?;
        version = 4;
    }
    if version < 2 {
        // 旧库只存文本：补齐类型与图片列，旧记录按文本处理。
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN kind INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE history_items ADD COLUMN image_png BLOB;
             ALTER TABLE history_items ADD COLUMN thumb_png BLOB;
             ALTER TABLE history_items ADD COLUMN image_width INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE history_items ADD COLUMN image_height INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 2;
             COMMIT;",
        )?;
        version = 2;
    }
    if version < 3 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN is_favorite INTEGER NOT NULL DEFAULT 0 CHECK (is_favorite IN (0, 1));
             PRAGMA user_version = 3;
             COMMIT;",
        )?;
        version = 3;
    }
    if version < 4 {
        // 文件大小用于列表展示；旧记录先记 0，重新复制后更新。
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN byte_size INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 4;
             COMMIT;",
        )?;
    }
    if version < 5 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN source_exe TEXT;
             PRAGMA user_version = 5;
             COMMIT;",
        )?;
    }
    if version < 6 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS excluded_apps (
                 path_key TEXT PRIMARY KEY,
                 path     TEXT NOT NULL
             );
             PRAGMA user_version = 6;
             COMMIT;",
        )?;
    }
    if version < SCHEMA_VERSION {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN phrase_name TEXT;
             PRAGMA user_version = 7;
             COMMIT;",
        )?;
    }
    Ok(())
}

/// 数据库位置的优先级：环境变量（自检/测试）> 用户配置 > 默认目录。
pub fn db_path() -> PathBuf {
    if let Some(path) = std::env::var_os("CLIPBOARD_HISTORY_DB") {
        return PathBuf::from(path);
    }
    config::database_path().unwrap_or_else(default_db_path)
}

pub fn default_db_path() -> PathBuf {
    config::base_dir().join("history.db")
}

/// 环境变量指定位置时，设置页不提供修改入口。
pub fn path_is_overridden() -> bool {
    std::env::var_os("CLIPBOARD_HISTORY_DB").is_some()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn row_to_item(row: &Row<'_>) -> rusqlite::Result<HistoryItem> {
    Ok(HistoryItem {
        id: row.get("id")?,
        kind: ItemKind::from_code(row.get("kind")?),
        content: row.get("content")?,
        phrase_name: row.get("phrase_name")?,
        source_exe: row.get("source_exe")?,
        image_width: row.get::<_, i64>("image_width")?.max(0) as u32,
        image_height: row.get::<_, i64>("image_height")?.max(0) as u32,
        thumbnail: row.get("thumb_png")?,
        image: None,
        created_at: row.get("created_at")?,
        last_copied_at: row.get("last_copied_at")?,
        copy_count: row.get("copy_count")?,
        is_pinned: row.get::<_, i64>("is_pinned")? != 0,
        is_favorite: row.get::<_, i64>("is_favorite")? != 0,
    })
}

/// 详情行：在列表列的基础上多取原图 PNG。
fn row_to_full_item(row: &Row<'_>) -> rusqlite::Result<HistoryItem> {
    let mut item = row_to_item(row)?;
    item.image = row.get("image_png")?;
    Ok(item)
}

/// 列表查询不带原图，避免把大块 BLOB 读进内存。
const COLUMNS: &str =
    "id, kind, content, image_width, image_height, thumb_png, created_at, last_copied_at, copy_count, is_pinned, is_favorite, source_exe, phrase_name";

fn upsert(conn: &mut Connection, item: NewItem, source_exe: Option<&str>) -> Result<Reply, String> {
    let (kind, content, hash, image, byte_size) = match item {
        NewItem::Text(text) => {
            if !is_recordable(&text) {
                return Err("空文本不入库".into());
            }
            let hash = content_hash(&text);
            let byte_size = text.len() as u64;
            (ItemKind::Text, text, hash, None, byte_size)
        }
        NewItem::Files {
            paths,
            preview,
            byte_size,
        } => {
            if paths.is_empty() {
                return Err("空文件列表不入库".into());
            }
            let content = files_content(&paths);
            let hash = bytes_hash(FILES_DOMAIN, content.as_bytes());
            (ItemKind::Files, content, hash, preview, byte_size)
        }
        NewItem::Image(payload) => {
            let hash = bytes_hash(IMAGE_DOMAIN, &payload.png);
            let byte_size = payload.png.len() as u64;
            // 正文只用于检索（例如搜索「图片」），写回时使用原图。
            let content = format!("图片 {} × {}", payload.width, payload.height);
            (ItemKind::Image, content, hash, Some(payload), byte_size)
        }
    };
    let timestamp = now();
    let tx = conn.transaction().map_err(to_msg)?;
    if let Some(source) = source_exe {
        let excluded = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM excluded_apps WHERE path_key = ?1)",
                [app_path_key(source)],
                |row| row.get::<_, bool>(0),
            )
            .map_err(to_msg)?;
        if excluded {
            return Ok(Reply::ExcludedSource);
        }
    }

    let existing: Option<i64> = tx
        .query_row(
            "SELECT id FROM history_items WHERE content_hash = ?1",
            params![hash],
            |row| row.get(0),
        )
        .optional()
        .map_err(to_msg)?;

    let (id, is_new) = match existing {
        Some(id) => {
            tx.execute(
                "UPDATE history_items
                    SET last_copied_at = ?1, copy_count = copy_count + 1, byte_size = ?3, source_exe = ?4
                  WHERE id = ?2",
                params![timestamp, id, byte_size as i64, source_exe],
            )
            .map_err(to_msg)?;
            (id, false)
        }
        None => {
            let (png, thumbnail, width, height) = match image {
                Some(payload) => (
                    Some(payload.png),
                    Some(payload.thumbnail),
                    i64::from(payload.width),
                    i64::from(payload.height),
                ),
                None => (None, None, 0, 0),
            };
            tx.execute(
                "INSERT INTO history_items
                    (kind, content, content_hash, image_png, thumb_png, image_width,
                     image_height, byte_size, created_at, last_copied_at, copy_count, is_pinned,
                     source_exe)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, 1, 0, ?10)",
                params![
                    kind.code(),
                    content,
                    hash,
                    png,
                    thumbnail,
                    width,
                    height,
                    byte_size as i64,
                    timestamp,
                    source_exe,
                ],
            )
            .map_err(to_msg)?;
            (tx.last_insert_rowid(), true)
        }
    };

    let evicted = trim(&tx)?;
    let item = tx
        .query_row(
            &format!("SELECT {COLUMNS} FROM history_items WHERE id = ?1"),
            params![id],
            row_to_item,
        )
        .map_err(to_msg)?;
    tx.commit().map_err(to_msg)?;
    Ok(Reply::Upserted {
        item,
        is_new,
        evicted,
    })
}

/// 只清理最旧的非置顶、非收藏记录；置顶和收藏永不参与清理。
fn trim(conn: &Connection) -> Result<usize, String> {
    let expired = trim_expired(conn)?;
    let capacity: i64 = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'capacity'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(to_msg)?
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_CAPACITY);

    conn.execute(
        "DELETE FROM history_items
          WHERE is_pinned = 0
            AND is_favorite = 0
            AND id NOT IN (
                SELECT id FROM history_items
                 WHERE is_pinned = 0
                   AND is_favorite = 0
                 ORDER BY last_copied_at DESC, id DESC
                 LIMIT ?1
            )",
        params![capacity],
    )
    .map(|overflow| expired + overflow)
    .map_err(to_msg)
}

pub fn retention_days(value: Option<&str>) -> i64 {
    value
        .and_then(|text| text.parse().ok())
        .filter(|days| RETENTION_OPTIONS.iter().any(|&(option, _)| option == *days))
        .unwrap_or(0)
}

fn trim_expired(conn: &Connection) -> Result<usize, String> {
    let days = retention_days(get_setting(conn, RETENTION_SETTING)?.as_deref());
    if days == 0 {
        return Ok(0);
    }
    conn.execute(
        "DELETE FROM history_items WHERE is_pinned = 0 AND is_favorite = 0 AND last_copied_at < ?1",
        params![now() - days * 86_400],
    )
    .map_err(to_msg)
}

fn set_retention(conn: &mut Connection, days: i64) -> Result<usize, String> {
    let tx = conn.transaction().map_err(to_msg)?;
    set_setting(&tx, RETENTION_SETTING, &days.to_string())?;
    let affected = trim_expired(&tx)?;
    tx.commit().map_err(to_msg)?;
    Ok(affected)
}

fn list(conn: &Connection, offset: u32, limit: u32, scope: Scope) -> Result<Reply, String> {
    let filter = scope.where_clause();
    let where_sql = if filter.is_empty() {
        String::new()
    } else {
        format!("WHERE {filter}")
    };
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM history_items {where_sql}"),
            [],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM history_items
              {where_sql}
              ORDER BY is_pinned DESC, last_copied_at DESC, id DESC
              LIMIT ?1 OFFSET ?2"
        ))
        .map_err(to_msg)?;
    let rows = stmt
        .query_map(params![limit, offset], row_to_item)
        .map_err(to_msg)?;
    let items = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(to_msg)?;
    Ok(Reply::Items { items, total })
}

/// 转义 LIKE 通配符，让用户输入按字面匹配。
fn like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn search(
    conn: &Connection,
    query: &str,
    offset: u32,
    limit: u32,
    scope: Scope,
) -> Result<Reply, String> {
    let pattern = like_pattern(query);
    let filter = scope.where_clause();
    let scope_filter = if filter.is_empty() {
        String::new()
    } else {
        format!("AND {filter}")
    };
    let matches =
        format!("(content LIKE ?1 ESCAPE '\\' OR phrase_name LIKE ?1 ESCAPE '\\') {scope_filter}");
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM history_items WHERE {matches}"),
            params![pattern],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM history_items
              WHERE {matches}
              ORDER BY is_pinned DESC, last_copied_at DESC, id DESC
              LIMIT ?2 OFFSET ?3"
        ))
        .map_err(to_msg)?;
    let rows = stmt
        .query_map(params![pattern, limit, offset], row_to_item)
        .map_err(to_msg)?;
    let items = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(to_msg)?;
    Ok(Reply::Items { items, total })
}

fn get(conn: &Connection, id: i64) -> Result<Option<HistoryItem>, String> {
    load(conn, id).map_err(to_msg)
}

fn set_pinned(conn: &Connection, id: i64, pinned: bool) -> Result<usize, String> {
    conn.execute(
        "UPDATE history_items SET is_pinned = ?1 WHERE id = ?2",
        params![i64::from(pinned), id],
    )
    .map_err(to_msg)
}

fn set_favorite(conn: &Connection, id: i64, favorite: bool) -> Result<usize, String> {
    conn.execute(
        "UPDATE history_items SET is_favorite = ?1 WHERE id = ?2",
        params![i64::from(favorite), id],
    )
    .map_err(to_msg)
}

fn set_phrase_name(conn: &Connection, id: i64, name: &str) -> Result<usize, String> {
    let name = name.trim();
    let name = (!name.is_empty()).then_some(name);
    conn.execute(
        "UPDATE history_items SET phrase_name = ?1 WHERE id = ?2",
        params![name, id],
    )
    .map_err(to_msg)
}

fn delete(conn: &Connection, id: i64) -> Result<usize, String> {
    conn.execute("DELETE FROM history_items WHERE id = ?1", params![id])
        .map_err(to_msg)
}

fn clear(conn: &Connection, include_pinned: bool) -> Result<usize, String> {
    let sql = if include_pinned {
        "DELETE FROM history_items"
    } else {
        "DELETE FROM history_items WHERE is_pinned = 0"
    };
    conn.execute(sql, []).map_err(to_msg)
}

fn count(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT COUNT(*) FROM history_items", [], |row| row.get(0))
        .map_err(to_msg)
}

fn counts(conn: &Connection) -> Result<Stats, String> {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(is_pinned), 0),
                COALESCE(SUM(kind = ?1), 0),
                COALESCE(SUM(kind = ?2), 0),
                COALESCE(SUM(is_favorite), 0)
           FROM history_items",
        params![ItemKind::Image.code(), ItemKind::Files.code()],
        |row| {
            Ok(Stats {
                total: row.get(0)?,
                pinned: row.get(1)?,
                images: row.get(2)?,
                files: row.get(3)?,
                favorites: row.get(4)?,
            })
        },
    )
    .map_err(to_msg)
}

fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(to_msg)
}

fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map(|_| ())
    .map_err(to_msg)
}

fn app_path_key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

fn set_app_excluded(conn: &Connection, path: &str, excluded: bool) -> Result<Vec<String>, String> {
    if !Path::new(path).is_absolute() {
        return Err("应用路径必须是绝对路径".into());
    }
    let key = app_path_key(path);
    let tx = conn.unchecked_transaction().map_err(to_msg)?;
    if excluded {
        tx.execute(
            "INSERT INTO excluded_apps(path_key, path) VALUES (?1, ?2)
             ON CONFLICT(path_key) DO NOTHING",
            params![key, path],
        )
    } else {
        tx.execute("DELETE FROM excluded_apps WHERE path_key = ?1", [key])
    }
    .map_err(to_msg)?;
    let apps = excluded_apps(&tx)?;
    tx.commit().map_err(to_msg)?;
    Ok(apps)
}

fn excluded_apps(conn: &Connection) -> Result<Vec<String>, String> {
    conn.prepare("SELECT path FROM excluded_apps ORDER BY path_key")
        .and_then(|mut stmt| stmt.query_map([], |row| row.get(0))?.collect())
        .map_err(to_msg)
}

/// 只读查询，供自检在重开数据库后验证持久化。
pub fn load(conn: &Connection, id: i64) -> rusqlite::Result<Option<HistoryItem>> {
    conn.query_row(
        &format!("SELECT {COLUMNS}, image_png FROM history_items WHERE id = ?1"),
        params![id],
        row_to_full_item,
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn
    }

    fn text(value: &str) -> NewItem {
        NewItem::Text(value.to_string())
    }

    fn upsert(conn: &mut Connection, item: NewItem) -> Result<Reply, String> {
        super::upsert(conn, item, None)
    }

    #[test]
    fn source_follows_the_most_recent_copy_of_a_record() {
        let mut conn = memory_db();
        let first = r"C:\Windows\explorer.exe";
        let second = r"C:\Apps\Editor\editor.exe";
        let mut id = None;
        for (index, source) in [Some(first), Some(second), None].into_iter().enumerate() {
            let Reply::Upserted { item, is_new, .. } =
                super::upsert(&mut conn, text("相同内容"), source).unwrap()
            else {
                panic!("unexpected reply");
            };
            assert_eq!(item.id, *id.get_or_insert(item.id));
            assert_eq!(is_new, index == 0);
            assert_eq!(item.source_exe.as_deref(), source);
            assert_eq!(
                get(&conn, item.id).unwrap().unwrap().source_exe.as_deref(),
                source,
            );
        }
    }

    #[test]
    fn dedup_updates_instead_of_inserting() {
        let mut conn = memory_db();
        let first = upsert(&mut conn, text("你好")).unwrap();
        let second = upsert(&mut conn, text("你好")).unwrap();
        match (first, second) {
            (
                Reply::Upserted {
                    item: a, is_new: true, ..
                },
                Reply::Upserted {
                    item: b, is_new: false, ..
                },
            ) => {
                assert_eq!(a.id, b.id);
                assert_eq!(b.copy_count, 2);
                assert_eq!(b.created_at, a.created_at);
            }
            _ => panic!("unexpected replies"),
        }
        assert_eq!(count(&conn).unwrap(), 1);
    }

    #[test]
    fn raw_text_is_preserved_exactly() {
        let mut conn = memory_db();
        let sample = "  第一行\r\n第二行\temoji 🙂  ";
        upsert(&mut conn, text(sample)).unwrap();
        let id = count(&conn).unwrap();
        let stored = get(&conn, id).unwrap().unwrap();
        assert_eq!(stored.content, sample);
        assert_eq!(stored.kind, ItemKind::Text);
    }

    #[test]
    fn file_records_store_paths_as_content() {
        let mut conn = memory_db();
        let paths = vec![r"C:\a.txt".to_string(), r"D:\备份".to_string()];
        let Reply::Upserted { item, .. } = upsert(
            &mut conn,
            NewItem::Files {
                paths: paths.clone(),
                preview: None,
                byte_size: 0,
            },
        )
        .unwrap()
        else {
            panic!("unexpected reply");
        };
        assert_eq!(item.kind, ItemKind::Files);
        assert_eq!(item.content, "C:\\a.txt\r\nD:\\备份");
        assert_eq!(item.file_count(), 2);
        assert_eq!(item.preview(40), "a.txt、备份");
        assert!(item.thumbnail.is_none());

        // 同样的内容作为文本记录应单独保存，不覆盖文件记录。
        upsert(&mut conn, text("C:\\a.txt\r\nD:\\备份")).unwrap();
        assert_eq!(count(&conn).unwrap(), 2);
    }

    #[test]
    fn file_records_can_carry_an_image_preview() {
        let mut conn = memory_db();
        let png = crate::infrastructure::image::encode_png(&[1, 2, 3, 255].repeat(4), 2, 2).unwrap();
        upsert(
            &mut conn,
            NewItem::Files {
                paths: vec![r"C:\图片\照片.jpg".to_string()],
                byte_size: 0,
                preview: Some(ImagePayload {
                    png: png.clone(),
                    thumbnail: png.clone(),
                    width: 2,
                    height: 2,
                }),
            },
        )
        .unwrap();

        let Reply::Items { items, .. } = list(&conn, 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(items[0].kind, ItemKind::Files);
        assert_eq!(items[0].preview(40), "照片.jpg");
        assert_eq!(items[0].thumbnail.as_deref(), Some(png.as_slice()));
        assert!(items[0].image.is_none());

        let Reply::Items { total, .. } = list(&conn, 0, 10, Scope::Files).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 1);
        let Reply::Items { total, .. } = list(&conn, 0, 10, Scope::Images).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 0);

        let full = get(&conn, items[0].id).unwrap().unwrap();
        assert_eq!(full.image.as_deref(), Some(png.as_slice()));
        assert_eq!((full.image_width, full.image_height), (2, 2));
    }

    #[test]
    fn image_records_keep_thumbnail_and_load_full_png_on_demand() {
        let mut conn = memory_db();
        let png = crate::infrastructure::image::encode_png(&[255, 0, 0, 255], 1, 1).unwrap();
        let Reply::Upserted { item, is_new, .. } = upsert(
            &mut conn,
            NewItem::Image(ImagePayload {
                png: png.clone(),
                thumbnail: png.clone(),
                width: 1,
                height: 1,
            }),
        )
        .unwrap()
        else {
            panic!("unexpected reply");
        };
        assert!(is_new);
        assert_eq!(item.kind, ItemKind::Image);
        assert_eq!(item.preview(40), "图片 1 × 1");

        let Reply::Items { items, .. } = list(&conn, 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        // 列表只带缩略图，不带原图。
        assert_eq!(items[0].thumbnail.as_deref(), Some(png.as_slice()));
        assert!(items[0].image.is_none());

        let full = get(&conn, item.id).unwrap().unwrap();
        assert_eq!(full.image.as_deref(), Some(png.as_slice()));
        assert_eq!((full.image_width, full.image_height), (1, 1));

        // 同一张图再次复制只累加次数。
        let Reply::Upserted { is_new, .. } = upsert(
            &mut conn,
            NewItem::Image(ImagePayload {
                png,
                thumbnail: Vec::new(),
                width: 1,
                height: 1,
            }),
        )
        .unwrap()
        else {
            panic!("unexpected reply");
        };
        assert!(!is_new);
        assert_eq!(count(&conn).unwrap(), 1);
    }

    #[test]
    fn version_one_database_is_upgraded() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE history_items (
                 id INTEGER PRIMARY KEY,
                 content TEXT NOT NULL,
                 content_hash TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL,
                 last_copied_at INTEGER NOT NULL,
                 copy_count INTEGER NOT NULL DEFAULT 1,
                 is_pinned INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings(key, value) VALUES ('capacity', '1000');
             INSERT INTO history_items(content, content_hash, created_at, last_copied_at, copy_count, is_pinned)
                 VALUES ('旧记录', 'hash', 1, 1, 1, 0);
             PRAGMA user_version = 1;",
        )
        .unwrap();

        migrate(&conn).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let item = get(&conn, 1).unwrap().unwrap();
        assert_eq!(item.kind, ItemKind::Text);
        assert_eq!(item.content, "旧记录");
        assert!(item.source_exe.is_none());
        assert!(item.phrase_name.is_none());
        let byte_size: i64 = conn
            .query_row("SELECT byte_size FROM history_items WHERE id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(byte_size, 0);
        assert!(!item.is_favorite);
        assert!(item.thumbnail.is_none());
        assert!(item.image.is_none());
        assert!(excluded_apps(&conn).unwrap().is_empty());
    }

    #[test]
    fn excluded_apps_skip_new_and_repeated_captures_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let mut recorder = open(&path).unwrap();
        let settings = open(&path).unwrap();
        let editor = r"C:\Apps\Éditeur.exe";
        let same_editor = "c:/apps/éditeur.exe";
        let other_editor = r"D:\Apps\Éditeur.exe";
        let Reply::Upserted { item: existing, .. } =
            super::upsert(&mut recorder, text("旧记录"), Some(editor)).unwrap()
        else {
            panic!("unexpected reply");
        };

        set_app_excluded(&settings, editor, true).unwrap();
        set_app_excluded(&settings, same_editor, true).unwrap();
        assert_eq!(excluded_apps(&settings).unwrap(), [editor]);
        for value in ["旧记录", "新内容"] {
            assert!(matches!(
                super::upsert(&mut recorder, text(value), Some(same_editor)).unwrap(),
                Reply::ExcludedSource
            ));
        }
        assert_eq!(count(&recorder).unwrap(), 1);
        assert_eq!(get(&recorder, existing.id).unwrap().unwrap().copy_count, 1);

        assert!(matches!(
            super::upsert(&mut recorder, text("另一路径"), Some(other_editor)).unwrap(),
            Reply::Upserted { .. }
        ));
        super::upsert(&mut recorder, text("未知来源"), None).unwrap();
        assert_eq!(count(&recorder).unwrap(), 3);

        set_app_excluded(&settings, same_editor, false).unwrap();
        assert!(excluded_apps(&settings).unwrap().is_empty());
        let Reply::Upserted { item, .. } =
            super::upsert(&mut recorder, text("旧记录"), Some(editor)).unwrap()
        else {
            panic!("unexpected reply");
        };
        assert_eq!(item.id, existing.id);
        assert_eq!(item.copy_count, 2);
    }

    #[test]
    fn trim_keeps_pinned_and_newest() {
        let mut conn = memory_db();
        conn.execute("UPDATE settings SET value='2' WHERE key='capacity'", [])
            .unwrap();
        for value in ["a", "b", "c", "d"] {
            upsert(&mut conn, text(value)).unwrap();
        }
        let Reply::Items { items: hits, .. } = search(&conn, "d", 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        let pinned_id = hits[0].id;
        set_pinned(&conn, pinned_id, true).unwrap();
        upsert(&mut conn, text("e")).unwrap();

        let Reply::Items { items, .. } = list(&conn, 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        let contents: Vec<_> = items.iter().map(|i| i.content.as_str()).collect();
        // 容量 2 只约束非置顶：置顶的 d 保留，非置顶保留最新的 e、c。
        assert_eq!(contents, vec!["d", "e", "c"]);
        assert!(items[0].is_pinned);
    }

    #[test]
    fn retention_expires_only_unprotected_records_by_last_copy() {
        let mut conn = memory_db();
        for content in ["expired", "pinned", "favorite", "recently copied"] {
            upsert(&mut conn, text(content)).unwrap();
        }
        let old = now() - 8 * 86_400;
        conn.execute("UPDATE history_items SET created_at = ?1, last_copied_at = ?1", [old])
            .unwrap();
        conn.execute("UPDATE history_items SET is_pinned = 1 WHERE content = 'pinned'", [])
            .unwrap();
        conn.execute("UPDATE history_items SET is_favorite = 1 WHERE content = 'favorite'", [])
            .unwrap();
        assert_eq!(trim_expired(&conn).unwrap(), 0);

        upsert(&mut conn, text("recently copied")).unwrap();
        assert_eq!(set_retention(&mut conn, 7).unwrap(), 1);
        let Reply::Items { items, .. } = list(&conn, 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        let contents: Vec<_> = items.iter().map(|item| item.content.as_str()).collect();
        assert_eq!(contents, ["pinned", "recently copied", "favorite"]);
    }

    #[test]
    fn pages_and_pinned_filter_report_totals() {
        let mut conn = memory_db();
        for value in ["a", "b", "c"] {
            upsert(&mut conn, text(value)).unwrap();
        }

        let Reply::Items { items, total } = list(&conn, 1, 1, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 3);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "b");

        let Reply::Items { items: hits, .. } = search(&conn, "b", 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        set_pinned(&conn, hits[0].id, true).unwrap();
        set_favorite(&conn, hits[0].id, true).unwrap();

        let Reply::Items { items, total } = list(&conn, 0, 10, Scope::Pinned).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 1);
        assert_eq!(items[0].content, "b");

        let Reply::Items { items, total } = list(&conn, 0, 10, Scope::Favorites).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 1);
        assert_eq!(items[0].content, "b");

        assert_eq!(
            counts(&conn).unwrap(),
            Stats {
                total: 3,
                pinned: 1,
                images: 0,
                files: 0,
                favorites: 1,
            }
        );
    }

    #[test]
    fn notes_survive_reopening_and_favorite_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("phrases.db");
        let mut conn = open(&path).unwrap();
        let Reply::Upserted { item, .. } = upsert(&mut conn, text("原始正文")).unwrap() else {
            panic!("unexpected reply");
        };
        let id = item.id;
        assert_eq!(set_phrase_name(&conn, id, "旧名称").unwrap(), 1);
        assert_eq!(set_phrase_name(&conn, id, "  收货%_地址  ").unwrap(), 1);
        upsert(&mut conn, text(&item.content)).unwrap();
        drop(conn);
        let conn = open(&path).unwrap();

        let Reply::Items { items, total } =
            search(&conn, "%_", 0, 1, Scope::All).unwrap()
        else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 1);
        assert_eq!(items[0].id, id);
        assert_eq!(items[0].phrase_name.as_deref(), Some("收货%_地址"));
        assert_eq!(items[0].content, "原始正文");
        assert_eq!(items[0].copy_count, 2);

        let search_total = |query, scope| match search(&conn, query, 0, 10, scope).unwrap() {
            Reply::Items { total, .. } => total,
            _ => panic!("unexpected reply"),
        };
        assert_eq!(search_total("原始", Scope::All), 1);
        assert_eq!(search_total("旧名称", Scope::All), 0);
        assert_eq!(search_total("收货", Scope::Images), 0);
        assert_eq!(search_total("收货", Scope::Files), 0);
        assert_eq!(search_total("收货", Scope::Pinned), 0);
        assert_eq!(search_total("收货", Scope::Favorites), 0);

        set_favorite(&conn, id, true).unwrap();
        assert_eq!(search_total("收货", Scope::Favorites), 1);
        set_favorite(&conn, id, false).unwrap();
        assert_eq!(search_total("收货", Scope::Favorites), 0);
        assert_eq!(search_total("收货", Scope::All), 1);
        set_phrase_name(&conn, id, "  ").unwrap();
        assert!(get(&conn, id).unwrap().unwrap().phrase_name.is_none());
        assert_eq!(search_total("收货", Scope::All), 0);
    }

    #[test]
    fn search_escapes_wildcards() {
        let mut conn = memory_db();
        upsert(&mut conn, text("100% done")).unwrap();
        upsert(&mut conn, text("100x done")).unwrap();
        let Reply::Items { items: hits, .. } = search(&conn, "%", 0, 10, Scope::All).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].content, "100% done");
    }

    #[test]
    fn settings_round_trip() {
        let conn = memory_db();
        assert_eq!(get_setting(&conn, "shortcut").unwrap(), None);
        set_setting(&conn, "shortcut", "mod-shift-c").unwrap();
        assert_eq!(
            get_setting(&conn, "shortcut").unwrap().as_deref(),
            Some("mod-shift-c")
        );
        set_setting(&conn, "shortcut", "mod-alt-x").unwrap();
        assert_eq!(
            get_setting(&conn, "shortcut").unwrap().as_deref(),
            Some("mod-alt-x")
        );
    }

    #[test]
    fn relocating_moves_records_and_removes_old_files() {
        let dir = std::env::temp_dir().join(format!(
            "clipboard-move-test-{}-{}",
            std::process::id(),
            now()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("old.db");
        let to = dir.join("nested/new.db");
        let mut conn = open(&from).unwrap();
        upsert(&mut conn, text("迁移内容")).unwrap();

        let mut saved = None;
        let conn = relocate(conn, &from, &to, |path| {
            saved = Some(path.to_path_buf());
            Ok(())
        })
        .expect("迁移应成功");

        assert_eq!(saved.as_deref(), Some(to.as_path()));
        assert!(!from.exists());
        assert!(to.exists());
        assert_eq!(count(&conn).unwrap(), 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
