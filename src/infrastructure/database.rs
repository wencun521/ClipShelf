//! SQLite 存储线程：进程内唯一写入路径。
//!
//! 采用 Schema v8 冷热物理分表：
//! - 热表 `history_items` 仅存放紧凑元数据、240 字以内预览与小缩略图，彻底消除 B-Tree 溢出页链；
//! - 冷表 `history_payloads` 存放完整大文本与原图 PNG，仅在写回、另存为或详情截断查询时按主键读取；
//! - 主线程只通过 `Command` 与这里通信，连接不出线程。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::domain::item::{
    DetailItem, HistorySummary, LIST_PREVIEW_CHARS, flatten_text_preview, has_image_extension,
    summarize_files,
};
use crate::domain::service::{
    FILES_DOMAIN, IMAGE_DOMAIN, bytes_hash, content_hash, files_content, is_recordable,
};
use crate::domain::{ClipboardCapture, HistoryItem, ItemKind};
use crate::infrastructure::{config, image};

mod backup;
pub use backup::PreparedRestore;

pub const DEFAULT_CAPACITY: i64 = 1_000;
pub const RETENTION_SETTING: &str = "retention_days";
pub const RETENTION_OPTIONS: [(i64, &str); 4] =
    [(0, "不限"), (7, "7 天"), (30, "30 天"), (90, "90 天")];
const SCHEMA_VERSION: i64 = 8;

/// 单条文本记录允许入库的最大 UTF-8 字节数（32 MB）。
pub const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;

/// 触发主动 `PRAGMA shrink_memory` 的单次写入字节阈值（256 KB）。
const SHRINK_THRESHOLD_BYTES: u64 = 256 * 1024;

/// 图片记录或文件预览需要的图片数据。
pub struct ImagePayload {
    /// 原图 PNG 字节；文件记录仅保存缩略图时可为 `None`。
    pub png: Option<Vec<u8>>,
    /// 列表用的缩略图 PNG 字节。
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 一次入库请求的完整内容。
pub enum NewItem {
    Text(String),
    #[cfg(test)]
    Files {
        paths: Vec<String>,
        /// 文件里有图片时顺带保存的缩略图预览。
        preview: Option<ImagePayload>,
        /// 路径对应文件的总字节数，目录按 0 计。
        byte_size: u64,
    },
    #[cfg(test)]
    Image(ImagePayload),
}

/// 详情抽屉查询结果：文本已在 SQLite 侧按上限截断，原图字节仅用于一次性解码后即丢弃。
pub struct DetailPayload {
    pub item: DetailItem,
    pub image_png: Option<Vec<u8>>,
    pub thumb_png: Option<Vec<u8>>,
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
    fn where_clause(self, alias: &str) -> String {
        let prefix = if alias.is_empty() {
            String::new()
        } else {
            format!("{alias}.")
        };
        match self {
            Self::All => String::new(),
            Self::Images => format!("{prefix}kind = {}", ItemKind::Image.code()),
            Self::Files => format!("{prefix}kind = {}", ItemKind::Files.code()),
            Self::Favorites => format!("{prefix}is_favorite = 1"),
            Self::Pinned => format!("{prefix}is_pinned = 1"),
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
    /// 后台完整处理一次剪贴板捕获（先判排除应用与哈希去重，仅新记录才做 WIC 流式缩略图解码）。
    Capture {
        capture: ClipboardCapture,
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
    GetDetail {
        id: i64,
        max_chars: usize,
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
    /// 窗口收起到托盘或空闲时主动释放 SQLite 空闲缓存页并推进 WAL 检查点。
    ShrinkMemory,
    Shutdown,
}

pub enum Reply {
    Upserted {
        item: HistorySummary,
        is_new: bool,
        evicted: usize,
    },
    ExcludedSource,
    Items {
        items: Vec<HistorySummary>,
        total: i64,
    },
    Item(Option<HistoryItem>),
    Detail(Option<DetailPayload>),
    Done {
        affected: usize,
    },
    Count(i64),
    Counts(Stats),
    Setting(Option<String>),
    ExcludedApps(Vec<String>),
    RestoreReady(PreparedRestore),
    Restored {
        previous_backup: PathBuf,
    },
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
    configure_connection_memory(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure_connection_memory(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // 封顶单连接页缓存为 2 MB，防止读写大文本/大 BLOB 后长期滞留页缓存。
    conn.pragma_update(None, "cache_size", -2048)?;
    // 临时表和排序走文件而非内存。
    conn.pragma_update(None, "temp_store", "FILE")?;
    // 禁用 mmap，避免随着数据库增长抬高进程工作集。
    conn.pragma_update(None, "mmap_size", 0)?;
    // 检查点后将 -wal 文件截断封顶在 4 MB。
    conn.pragma_update(None, "journal_size_limit", 4 * 1024 * 1024)?;
    Ok(())
}

pub fn shrink_memory(conn: &Connection) {
    let _ = conn.execute_batch("PRAGMA shrink_memory;");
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
            Command::Capture {
                capture,
                source_exe,
                reply,
            } => {
                respond(
                    reply,
                    upsert_capture(
                        conn.as_mut().expect("数据库连接"),
                        capture,
                        source_exe.as_deref(),
                    ),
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
            Command::GetDetail {
                id,
                max_chars,
                reply,
            } => {
                respond(reply, get_detail(db!(), id, max_chars).map(Reply::Detail));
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
                let res = delete(db!(), id).map(|affected| Reply::Done { affected });
                shrink_memory(db!());
                respond(reply, res);
            }
            Command::Clear {
                include_pinned,
                reply,
            } => {
                let res = clear(db!(), include_pinned).map(|affected| Reply::Done { affected });
                shrink_memory(db!());
                respond(reply, res);
            }
            Command::Trim { reply } => {
                let res = trim(db!()).map(|affected| Reply::Done { affected });
                shrink_memory(db!());
                respond(reply, res);
            }
            Command::TrimExpired { reply } => {
                let res = trim_expired(db!()).map(|affected| Reply::Done { affected });
                shrink_memory(db!());
                respond(reply, res);
            }
            Command::SetRetention { days, reply } => {
                let conn_mut = conn.as_mut().expect("数据库连接");
                let res = set_retention(conn_mut, days).map(|affected| Reply::Done { affected });
                shrink_memory(conn_mut);
                respond(reply, res);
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
                let res = backup::export(db!(), &target).map(|()| Reply::Done { affected: 1 });
                shrink_memory(db!());
                respond(reply, res);
            }
            Command::PrepareRestore { source, reply } => {
                respond(
                    reply,
                    backup::prepare_restore(source, &path).map(Reply::RestoreReady),
                );
            }
            Command::RestoreBackup { backup, reply } => {
                let res = backup::restore(backup, &path)
                    .map(|previous_backup| Reply::Restored { previous_backup });
                shrink_memory(db!());
                respond(reply, res);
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
                        respond(reply, Err(err));
                        break;
                    }
                }
            }
            Command::ShrinkMemory => {
                shrink_memory(db!());
                let _ = db!().query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()));
            }
            Command::Shutdown => break,
        }
    }
}

/// 把 `conn` 复制到 `target`，保存位置后在新位置打开；失败时尽量保留原连接。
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

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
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
                 is_favorite     INTEGER NOT NULL DEFAULT 0 CHECK (is_favorite IN (0, 1)),
                 source_exe      TEXT,
                 phrase_name     TEXT,
                 file_count      INTEGER NOT NULL DEFAULT 0,
                 first_path      TEXT,
                 can_preview     INTEGER NOT NULL DEFAULT 0 CHECK (can_preview IN (0, 1))
             );
             CREATE TABLE IF NOT EXISTS history_payloads (
                 item_id         INTEGER PRIMARY KEY REFERENCES history_items(id) ON DELETE CASCADE,
                 text_content    TEXT,
                 image_png       BLOB
             );
             CREATE TRIGGER IF NOT EXISTS trg_history_items_delete
             AFTER DELETE ON history_items
             BEGIN
                 DELETE FROM history_payloads WHERE item_id = OLD.id;
             END;
             CREATE INDEX IF NOT EXISTS idx_history_items_last_copied
                 ON history_items(is_pinned, last_copied_at DESC);
             CREATE INDEX IF NOT EXISTS idx_history_items_stats
                 ON history_items(kind, is_pinned, is_favorite);
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS excluded_apps (
                 path_key TEXT PRIMARY KEY,
                 path     TEXT NOT NULL
             );
             INSERT OR IGNORE INTO settings(key, value) VALUES ('capacity', '1000');
             PRAGMA user_version = 8;
             COMMIT;",
        )?;
        return Ok(());
    }
    if version < 2 {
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
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN byte_size INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 4;
             COMMIT;",
        )?;
        version = 4;
    }
    if version < 5 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN source_exe TEXT;
             PRAGMA user_version = 5;
             COMMIT;",
        )?;
        version = 5;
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
        version = 6;
    }
    if version < 7 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE history_items ADD COLUMN phrase_name TEXT;
             PRAGMA user_version = 7;
             COMMIT;",
        )?;
    }
    if version < SCHEMA_VERSION {
        migrate_to_v8(conn)?;
    }
    Ok(())
}

/// 将旧版单表平滑拆分为冷热双表，并在不把大 BLOB / 超大文本读入 Rust 的前提下回收热表溢出页。
fn migrate_to_v8(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    if !has_column(&tx, "history_items", "file_count")? {
        tx.execute_batch(
            "ALTER TABLE history_items ADD COLUMN file_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has_column(&tx, "history_items", "first_path")? {
        tx.execute_batch("ALTER TABLE history_items ADD COLUMN first_path TEXT;")?;
    }
    if !has_column(&tx, "history_items", "can_preview")? {
        tx.execute_batch(
            "ALTER TABLE history_items ADD COLUMN can_preview INTEGER NOT NULL DEFAULT 0 CHECK (can_preview IN (0, 1));",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_payloads (
             item_id      INTEGER PRIMARY KEY REFERENCES history_items(id) ON DELETE CASCADE,
             text_content TEXT,
             image_png    BLOB
         );
         CREATE TRIGGER IF NOT EXISTS trg_history_items_delete
         AFTER DELETE ON history_items
         BEGIN
             DELETE FROM history_payloads WHERE item_id = OLD.id;
         END;
         CREATE INDEX IF NOT EXISTS idx_history_items_stats
             ON history_items(kind, is_pinned, is_favorite);

         -- 纯 SQL 页级搬运：大文本与原图 BLOB 直接写入冷表，不经过 Rust 堆内存。
         INSERT OR IGNORE INTO history_payloads (item_id, text_content, image_png)
         SELECT id,
                CASE WHEN kind IN (0, 2) THEN content ELSE NULL END,
                image_png
           FROM history_items
          WHERE kind IN (0, 2) OR image_png IS NOT NULL;

         -- 图片记录：清空热表原图列并标记可预览。
         UPDATE history_items
            SET image_png = NULL,
                can_preview = 1
          WHERE kind = 1;",
    )?;

    // 文本记录：只截取前 512 个字符（足以覆盖 240 对 CRLF）计算紧凑预览，写回热表以释放原溢出页链。
    let text_heads: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, SUBSTR(content, 1, 512)
               FROM history_items
              WHERE kind = 0",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut update_text =
            tx.prepare("UPDATE history_items SET content = ?1, image_png = NULL WHERE id = ?2")?;
        for (id, head) in text_heads {
            let preview = flatten_text_preview(&head, LIST_PREVIEW_CHARS);
            update_text.execute(params![preview, id])?;
        }
    }

    // 文件记录：提取预览文本、文件数、首路径与可预览标记，并清空热表 image_png。
    let file_rows: Vec<(i64, String, bool)> = {
        let mut stmt = tx.prepare(
            "SELECT id, content, image_png IS NOT NULL
               FROM history_items
              WHERE kind = 2",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut update_file = tx.prepare(
            "UPDATE history_items
                SET content = ?1,
                    image_png = NULL,
                    file_count = ?2,
                    first_path = ?3,
                    can_preview = ?4
              WHERE id = ?5",
        )?;
        for (id, raw_paths, had_blob) in file_rows {
            let meta = summarize_files(&raw_paths, LIST_PREVIEW_CHARS);
            let can_preview = i64::from(meta.can_preview || had_blob);
            update_file.execute(params![
                meta.preview,
                i64::from(meta.file_count),
                meta.first_path,
                can_preview,
                id,
            ])?;
        }
    }

    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    shrink_memory(conn);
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

const SUMMARY_COLUMNS: &str = "h.id, h.kind, h.content, h.thumb_png, h.created_at, \
    h.last_copied_at, h.copy_count, h.is_pinned, h.is_favorite, h.source_exe, h.phrase_name, \
    h.file_count, h.first_path, h.can_preview";

fn row_to_summary(row: &Row<'_>) -> rusqlite::Result<HistorySummary> {
    let thumb: Option<Vec<u8>> = row.get(3)?;
    #[cfg(not(test))]
    let _created_at: i64 = row.get(4)?;
    Ok(HistorySummary {
        id: row.get(0)?,
        kind: ItemKind::from_code(row.get(1)?),
        preview: row.get(2)?,
        thumbnail: thumb.map(Arc::from),
        #[cfg(test)]
        created_at: row.get(4)?,
        last_copied_at: row.get(5)?,
        copy_count: row.get(6)?,
        is_pinned: row.get::<_, i64>(7)? != 0,
        is_favorite: row.get::<_, i64>(8)? != 0,
        source_exe: row.get(9)?,
        phrase_name: row.get(10)?,
        file_count: row.get::<_, i64>(11)?.max(0) as u32,
        first_path: row.get(12)?,
        can_preview: row.get::<_, i64>(13)? != 0,
    })
}

fn row_to_full_item(row: &Row<'_>) -> rusqlite::Result<HistoryItem> {
    let kind = ItemKind::from_code(row.get("kind")?);
    let hot_content: String = row.get("hot_content")?;
    let cold_text: Option<String> = row.get("text_content")?;
    let content = match kind {
        ItemKind::Image => hot_content,
        ItemKind::Text | ItemKind::Files => cold_text.unwrap_or(hot_content),
    };
    Ok(HistoryItem {
        id: row.get("id")?,
        kind,
        content,
        #[cfg(test)]
        phrase_name: row.get("phrase_name")?,
        #[cfg(test)]
        source_exe: row.get("source_exe")?,
        image_width: row.get::<_, i64>("image_width")?.max(0) as u32,
        image_height: row.get::<_, i64>("image_height")?.max(0) as u32,
        thumbnail: row.get("thumb_png")?,
        image: row.get("cold_image_png")?,
        created_at: row.get("created_at")?,
        last_copied_at: row.get("last_copied_at")?,
        copy_count: row.get("copy_count")?,
        #[cfg(test)]
        is_pinned: row.get::<_, i64>("is_pinned")? != 0,
        #[cfg(test)]
        is_favorite: row.get::<_, i64>("is_favorite")? != 0,
    })
}

fn is_source_excluded(conn: &Connection, source_exe: Option<&str>) -> Result<bool, String> {
    let Some(source) = source_exe else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM excluded_apps WHERE path_key = ?1)",
        [app_path_key(source)],
        |row| row.get::<_, bool>(0),
    )
    .map_err(to_msg)
}

/// 剪贴板捕获后台直接入库：
/// 1. 先检查排除应用；
/// 2. 再计算哈希检查是否重复记录（重复记录只累加计数，完全跳过 WIC 图片解码与磁盘元数据读取！）；
/// 3. 仅全新记录才按需流式提取缩略图并写入冷热双表。
fn upsert_capture(
    conn: &mut Connection,
    capture: ClipboardCapture,
    source_exe: Option<&str>,
) -> Result<Reply, String> {
    if is_source_excluded(conn, source_exe)? {
        return Ok(Reply::ExcludedSource);
    }

    match capture {
        ClipboardCapture::Text(text) => {
            if !is_recordable(&text) {
                return Err("空文本不入库".into());
            }
            if text.len() > MAX_TEXT_BYTES {
                return Err(format!(
                    "文本超过 {} MB 上限，已跳过记录",
                    MAX_TEXT_BYTES / (1024 * 1024)
                ));
            }
            upsert(conn, NewItem::Text(text), source_exe)
        }
        ClipboardCapture::Files(paths) => {
            if paths.is_empty() {
                return Err("空文件列表不入库".into());
            }
            let raw_content = files_content(&paths);
            let hash = bytes_hash(FILES_DOMAIN, raw_content.as_bytes());
            let byte_size = total_file_size(&paths);

            // 若已有相同文件列表记录，直接走去重更新，跳过磁盘图片 WIC 解码。
            if find_existing_id(conn, &hash)?.is_some() {
                return upsert_prepared(
                    conn,
                    PreparedRecord::Files {
                        raw_content,
                        hash,
                        preview: None,
                        byte_size,
                    },
                    source_exe,
                );
            }

            let preview = paths
                .iter()
                .map(Path::new)
                .find(|path| has_image_extension(path))
                .and_then(|path| image::prepare_file_thumbnail(path).ok())
                .map(|thumb| ImagePayload {
                    // 文件记录不再把整张原图重编码进数据库，仅保存轻量列表缩略图。
                    png: None,
                    thumbnail: thumb.thumbnail,
                    width: thumb.width,
                    height: thumb.height,
                });

            upsert_prepared(
                conn,
                PreparedRecord::Files {
                    raw_content,
                    hash,
                    preview,
                    byte_size,
                },
                source_exe,
            )
        }
        ClipboardCapture::Image(png) => {
            if png.is_empty() {
                return Err("空图片不入库".into());
            }
            let hash = bytes_hash(IMAGE_DOMAIN, &png);
            let byte_size = png.len() as u64;
            if find_existing_id(conn, &hash)?.is_some() {
                return update_existing_only(conn, &hash, byte_size, source_exe);
            }
            let prepared = image::prepare(png)?;
            upsert_prepared(
                conn,
                PreparedRecord::Image {
                    hash,
                    payload: ImagePayload {
                        png: Some(prepared.png),
                        thumbnail: prepared.thumbnail,
                        width: prepared.width,
                        height: prepared.height,
                    },
                    byte_size,
                },
                source_exe,
            )
        }
        ClipboardCapture::PreparedImage {
            png,
            thumbnail,
            width,
            height,
        } => {
            if png.is_empty() {
                return Err("空图片不入库".into());
            }
            let hash = bytes_hash(IMAGE_DOMAIN, &png);
            let byte_size = png.len() as u64;
            if find_existing_id(conn, &hash)?.is_some() {
                return update_existing_only(conn, &hash, byte_size, source_exe);
            }
            upsert_prepared(
                conn,
                PreparedRecord::Image {
                    hash,
                    payload: ImagePayload {
                        png: Some(png),
                        thumbnail,
                        width,
                        height,
                    },
                    byte_size,
                },
                source_exe,
            )
        }
    }
}

enum PreparedRecord {
    Text {
        text: String,
        hash: String,
        byte_size: u64,
    },
    Files {
        raw_content: String,
        hash: String,
        preview: Option<ImagePayload>,
        byte_size: u64,
    },
    Image {
        hash: String,
        payload: ImagePayload,
        byte_size: u64,
    },
}

fn find_existing_id(conn: &Connection, hash: &str) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT id FROM history_items WHERE content_hash = ?1",
        params![hash],
        |row| row.get(0),
    )
    .optional()
    .map_err(to_msg)
}

fn update_existing_only(
    conn: &mut Connection,
    hash: &str,
    byte_size: u64,
    source_exe: Option<&str>,
) -> Result<Reply, String> {
    let timestamp = now();
    let tx = conn.transaction().map_err(to_msg)?;
    if is_source_excluded(&tx, source_exe)? {
        return Ok(Reply::ExcludedSource);
    }
    let Some(id) = find_existing_id(&tx, hash)? else {
        return Err("记录在并发更新中丢失".into());
    };
    tx.execute(
        "UPDATE history_items
            SET last_copied_at = ?1, copy_count = copy_count + 1, byte_size = ?3, source_exe = ?4
          WHERE id = ?2",
        params![timestamp, id, byte_size as i64, source_exe],
    )
    .map_err(to_msg)?;
    let evicted = trim(&tx)?;
    let item = load_summary(&tx, id)?;
    tx.commit().map_err(to_msg)?;
    if evicted > 0 {
        shrink_memory(conn);
    }
    Ok(Reply::Upserted {
        item,
        is_new: false,
        evicted,
    })
}

fn upsert(conn: &mut Connection, item: NewItem, source_exe: Option<&str>) -> Result<Reply, String> {
    let record = match item {
        NewItem::Text(text) => {
            if !is_recordable(&text) {
                return Err("空文本不入库".into());
            }
            if text.len() > MAX_TEXT_BYTES {
                return Err(format!(
                    "文本超过 {} MB 上限，已跳过记录",
                    MAX_TEXT_BYTES / (1024 * 1024)
                ));
            }
            let hash = content_hash(&text);
            let byte_size = text.len() as u64;
            PreparedRecord::Text {
                text,
                hash,
                byte_size,
            }
        }
        #[cfg(test)]
        NewItem::Files {
            paths,
            preview,
            byte_size,
        } => {
            if paths.is_empty() {
                return Err("空文件列表不入库".into());
            }
            let raw_content = files_content(&paths);
            let hash = bytes_hash(FILES_DOMAIN, raw_content.as_bytes());
            PreparedRecord::Files {
                raw_content,
                hash,
                preview,
                byte_size,
            }
        }
        #[cfg(test)]
        NewItem::Image(payload) => {
            let png_ref = payload.png.as_deref().ok_or("图片原图数据不能为空")?;
            let hash = bytes_hash(IMAGE_DOMAIN, png_ref);
            let byte_size = png_ref.len() as u64;
            PreparedRecord::Image {
                hash,
                payload,
                byte_size,
            }
        }
    };
    upsert_prepared(conn, record, source_exe)
}

fn upsert_prepared(
    conn: &mut Connection,
    record: PreparedRecord,
    source_exe: Option<&str>,
) -> Result<Reply, String> {
    let timestamp = now();
    let tx = conn.transaction().map_err(to_msg)?;
    if is_source_excluded(&tx, source_exe)? {
        return Ok(Reply::ExcludedSource);
    }

    let (hash_ref, byte_size) = match &record {
        PreparedRecord::Text {
            hash, byte_size, ..
        }
        | PreparedRecord::Files {
            hash, byte_size, ..
        }
        | PreparedRecord::Image {
            hash, byte_size, ..
        } => (hash.as_str(), *byte_size),
    };

    let existing = find_existing_id(&tx, hash_ref)?;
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
            let (
                kind,
                hash,
                hot_preview,
                cold_text,
                cold_png,
                thumbnail,
                width,
                height,
                file_count,
                first_path,
                can_preview,
            ) = match record {
                PreparedRecord::Text { text, hash, .. } => {
                    let preview = flatten_text_preview(&text, LIST_PREVIEW_CHARS);
                    (
                        ItemKind::Text,
                        hash,
                        preview,
                        Some(text),
                        None,
                        None,
                        0i64,
                        0i64,
                        0i64,
                        None,
                        false,
                    )
                }
                PreparedRecord::Files {
                    raw_content,
                    hash,
                    preview,
                    ..
                } => {
                    let meta = summarize_files(&raw_content, LIST_PREVIEW_CHARS);
                    let (png, thumb, w, h) = match preview {
                        Some(p) => (
                            p.png,
                            Some(p.thumbnail),
                            i64::from(p.width),
                            i64::from(p.height),
                        ),
                        None => (None, None, 0, 0),
                    };
                    let can_preview = meta.can_preview || png.is_some();
                    (
                        ItemKind::Files,
                        hash,
                        meta.preview,
                        Some(raw_content),
                        png,
                        thumb,
                        w,
                        h,
                        i64::from(meta.file_count),
                        meta.first_path,
                        can_preview,
                    )
                }
                PreparedRecord::Image { hash, payload, .. } => {
                    let preview = format!("图片 {} × {}", payload.width, payload.height);
                    (
                        ItemKind::Image,
                        hash,
                        preview,
                        None,
                        payload.png,
                        Some(payload.thumbnail),
                        i64::from(payload.width),
                        i64::from(payload.height),
                        0i64,
                        None,
                        true,
                    )
                }
            };

            tx.execute(
                "INSERT INTO history_items
                    (kind, content, content_hash, image_png, thumb_png, image_width,
                     image_height, byte_size, created_at, last_copied_at, copy_count, is_pinned,
                     source_exe, file_count, first_path, can_preview)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?8, 1, 0, ?9, ?10, ?11, ?12)",
                params![
                    kind.code(),
                    hot_preview,
                    hash,
                    thumbnail,
                    width,
                    height,
                    byte_size as i64,
                    timestamp,
                    source_exe,
                    file_count,
                    first_path,
                    i64::from(can_preview),
                ],
            )
            .map_err(to_msg)?;
            let id = tx.last_insert_rowid();

            if cold_text.is_some() || cold_png.is_some() {
                tx.execute(
                    "INSERT INTO history_payloads (item_id, text_content, image_png)
                     VALUES (?1, ?2, ?3)",
                    params![id, cold_text, cold_png],
                )
                .map_err(to_msg)?;
            }
            (id, true)
        }
    };

    let evicted = trim(&tx)?;
    let item = load_summary(&tx, id)?;
    tx.commit().map_err(to_msg)?;

    if (is_new && byte_size >= SHRINK_THRESHOLD_BYTES) || evicted > 0 {
        shrink_memory(conn);
    }

    Ok(Reply::Upserted {
        item,
        is_new,
        evicted,
    })
}

fn load_summary(conn: &Connection, id: i64) -> Result<HistorySummary, String> {
    conn.query_row(
        &format!("SELECT {SUMMARY_COLUMNS} FROM history_items h WHERE h.id = ?1"),
        params![id],
        row_to_summary,
    )
    .map_err(to_msg)
}

/// 文件记录的总字节数；目录本身按 0 计，不递归统计内容。
fn total_file_size(paths: &[String]) -> u64 {
    paths
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .sum()
}

/// 只清理最旧的非置顶、非收藏记录；置顶和收藏永不参与清理。
/// 冷表 `history_payloads` 由级联外键与删除触发器同步清理。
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
    let filter = scope.where_clause("h");
    let where_sql = if filter.is_empty() {
        String::new()
    } else {
        format!("WHERE {filter}")
    };
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM history_items h {where_sql}"),
            [],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM history_items h
              {where_sql}
              ORDER BY h.is_pinned DESC, h.last_copied_at DESC, h.id DESC
              LIMIT ?1 OFFSET ?2"
        ))
        .map_err(to_msg)?;
    let rows = stmt
        .query_map(params![limit, offset], row_to_summary)
        .map_err(to_msg)?;
    let items = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(to_msg)?;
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
    let filter = scope.where_clause("h");
    let scope_filter = if filter.is_empty() {
        String::new()
    } else {
        format!("AND {filter}")
    };
    // 优先在热表匹配备注或图片尺寸；文本与文件路径通过 EXISTS 在冷表中匹配，但绝不把冷表大正文拉进结果集。
    let matches = format!(
        "(h.phrase_name LIKE ?1 ESCAPE '\\' \
          OR (h.kind = 1 AND h.content LIKE ?1 ESCAPE '\\') \
          OR EXISTS (SELECT 1 FROM history_payloads p WHERE p.item_id = h.id AND p.text_content LIKE ?1 ESCAPE '\\')) \
         {scope_filter}"
    );
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM history_items h WHERE {matches}"),
            params![pattern],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM history_items h
              WHERE {matches}
              ORDER BY h.is_pinned DESC, h.last_copied_at DESC, h.id DESC
              LIMIT ?2 OFFSET ?3"
        ))
        .map_err(to_msg)?;
    let rows = stmt
        .query_map(params![pattern, limit, offset], row_to_summary)
        .map_err(to_msg)?;
    let items = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(to_msg)?;
    Ok(Reply::Items { items, total })
}

fn get(conn: &Connection, id: i64) -> Result<Option<HistoryItem>, String> {
    load(conn, id).map_err(to_msg)
}

/// 读取详情抽屉所需内容：
/// 通过 `SUBSTR(p.text_content, 1, max_chars + 1)` 仅读取头部溢出页，不触发全文 `LENGTH()` 扫描。
pub fn get_detail(
    conn: &Connection,
    id: i64,
    max_chars: usize,
) -> Result<Option<DetailPayload>, String> {
    let max_chars = max_chars.max(1);
    let fetch_chars = (max_chars.saturating_add(1)) as i64;
    let row = conn
        .query_row(
            "SELECT h.id, h.kind, h.content, h.image_width, h.image_height, h.byte_size,
                    h.phrase_name, h.source_exe, h.thumb_png,
                    SUBSTR(p.text_content, 1, ?2),
                    p.image_png
               FROM history_items h
               LEFT JOIN history_payloads p ON p.item_id = h.id
              WHERE h.id = ?1",
            params![id, fetch_chars],
            |row| {
                let kind = ItemKind::from_code(row.get(1)?);
                let hot_content: String = row.get(2)?;
                let image_width = row.get::<_, i64>(3)?.max(0) as u32;
                let image_height = row.get::<_, i64>(4)?.max(0) as u32;
                let byte_size = row.get::<_, i64>(5)?.max(0) as u64;
                let phrase_name: Option<String> = row.get(6)?;
                let source_exe: Option<String> = row.get(7)?;
                let thumb_png: Option<Vec<u8>> = row.get(8)?;
                let cold_head: Option<String> = row.get(9)?;
                let image_png: Option<Vec<u8>> = row.get(10)?;

                let raw = match kind {
                    ItemKind::Image => hot_content,
                    ItemKind::Text | ItemKind::Files => cold_head.unwrap_or(hot_content),
                };
                let (content, truncated) = match nth_char_boundary(&raw, max_chars) {
                    Some(idx) => (raw[..idx].to_string(), true),
                    None => (raw, false),
                };

                Ok(DetailPayload {
                    item: DetailItem {
                        id: row.get(0)?,
                        kind,
                        content,
                        truncated,
                        byte_size,
                        phrase_name,
                        source_exe,
                        image_width,
                        image_height,
                    },
                    image_png,
                    thumb_png,
                })
            },
        )
        .optional()
        .map_err(to_msg)?;

    if row.as_ref().is_some_and(|d| d.image_png.is_some()) {
        shrink_memory(conn);
    }
    Ok(row)
}

fn nth_char_boundary(text: &str, max_chars: usize) -> Option<usize> {
    text.char_indices().nth(max_chars).map(|(idx, _)| idx)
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
    // 命中覆盖索引 idx_history_items_stats(kind, is_pinned, is_favorite)，零表页与溢出页扫描。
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

/// 单条完整查询（冷热表联查），供写回剪贴板、另存为、外部预览和自检使用。
pub fn load(conn: &Connection, id: i64) -> rusqlite::Result<Option<HistoryItem>> {
    let item = conn
        .query_row(
            "SELECT h.id, h.kind, h.content AS hot_content, h.image_width, h.image_height,
                    h.thumb_png, h.created_at, h.last_copied_at, h.copy_count, h.is_pinned,
                    h.is_favorite, h.source_exe, h.phrase_name,
                    p.text_content, p.image_png AS cold_image_png
               FROM history_items h
               LEFT JOIN history_payloads p ON p.item_id = h.id
              WHERE h.id = ?1",
            params![id],
            row_to_full_item,
        )
        .optional()?;
    if item
        .as_ref()
        .is_some_and(|i| i.content.len() >= SHRINK_THRESHOLD_BYTES as usize || i.image.is_some())
    {
        shrink_memory(conn);
    }
    Ok(item)
}

#[cfg(test)]
mod tests;
