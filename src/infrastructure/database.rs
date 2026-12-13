//! SQLite 存储线程：进程内唯一写入路径。
//!
//! 主线程只通过 `Command` 与这里通信，连接不出线程。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::domain::HistoryItem;
use crate::domain::service::{content_hash, is_recordable};
use crate::infrastructure::config;

pub const DEFAULT_CAPACITY: i64 = 1_000;

pub enum Command {
    Upsert {
        text: String,
        reply: Sender<Reply>,
    },
    List {
        offset: u32,
        limit: u32,
        pinned_only: bool,
        reply: Sender<Reply>,
    },
    Search {
        query: String,
        offset: u32,
        limit: u32,
        pinned_only: bool,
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
    Items {
        items: Vec<HistoryItem>,
        total: i64,
    },
    Item(Option<HistoryItem>),
    Done {
        affected: usize,
    },
    Count(i64),
    Counts {
        total: i64,
        pinned: i64,
    },
    Setting(Option<String>),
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
            Command::Upsert { text, reply } => {
                respond(reply, upsert(conn.as_mut().expect("数据库连接"), &text));
            }
            Command::List {
                offset,
                limit,
                pinned_only,
                reply,
            } => {
                respond(reply, list(db!(), offset, limit, pinned_only));
            }
            Command::Search {
                query,
                offset,
                limit,
                pinned_only,
                reply,
            } => {
                respond(reply, search(db!(), &query, offset, limit, pinned_only));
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
            Command::Count { reply } => {
                respond(reply, count(db!()).map(Reply::Count));
            }
            Command::Counts { reply } => {
                respond(reply, counts(db!()).map(|(total, pinned)| Reply::Counts { total, pinned }));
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
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS history_items (
                 id              INTEGER PRIMARY KEY,
                 content         TEXT NOT NULL,
                 content_hash    TEXT NOT NULL UNIQUE,
                 created_at      INTEGER NOT NULL,
                 last_copied_at  INTEGER NOT NULL,
                 copy_count      INTEGER NOT NULL DEFAULT 1 CHECK (copy_count >= 1),
                 is_pinned       INTEGER NOT NULL DEFAULT 0 CHECK (is_pinned IN (0, 1))
             );
             CREATE INDEX IF NOT EXISTS idx_history_items_last_copied
                 ON history_items(is_pinned, last_copied_at DESC);
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             INSERT OR IGNORE INTO settings(key, value) VALUES ('capacity', '1000');
             PRAGMA user_version = 1;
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
        content: row.get("content")?,
        created_at: row.get("created_at")?,
        last_copied_at: row.get("last_copied_at")?,
        copy_count: row.get("copy_count")?,
        is_pinned: row.get::<_, i64>("is_pinned")? != 0,
    })
}

const COLUMNS: &str = "id, content, created_at, last_copied_at, copy_count, is_pinned";

fn upsert(conn: &mut Connection, text: &str) -> Result<Reply, String> {
    if !is_recordable(text) {
        return Err("空文本不入库".into());
    }
    let hash = content_hash(text);
    let timestamp = now();
    let tx = conn.transaction().map_err(to_msg)?;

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
                    SET last_copied_at = ?1, copy_count = copy_count + 1
                  WHERE id = ?2",
                params![timestamp, id],
            )
            .map_err(to_msg)?;
            (id, false)
        }
        None => {
            tx.execute(
                "INSERT INTO history_items
                    (content, content_hash, created_at, last_copied_at, copy_count, is_pinned)
                 VALUES (?1, ?2, ?3, ?3, 1, 0)",
                params![text, hash, timestamp],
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

/// 只清理最旧的非置顶记录；置顶永不参与清理。
fn trim(conn: &Connection) -> Result<usize, String> {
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
            AND id NOT IN (
                SELECT id FROM history_items
                 WHERE is_pinned = 0
                 ORDER BY last_copied_at DESC, id DESC
                 LIMIT ?1
            )",
        params![capacity],
    )
    .map_err(to_msg)
}

fn list(
    conn: &Connection,
    offset: u32,
    limit: u32,
    pinned_only: bool,
) -> Result<Reply, String> {
    let filter = if pinned_only { "WHERE is_pinned = 1" } else { "" };
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM history_items {filter}"),
            [],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM history_items
              {filter}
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
    pinned_only: bool,
) -> Result<Reply, String> {
    let pattern = like_pattern(query);
    let filter = if pinned_only {
        "AND is_pinned = 1"
    } else {
        ""
    };
    let total: i64 = conn
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM history_items
                  WHERE content LIKE ?1 ESCAPE '\\' {filter}"
            ),
            params![pattern],
            |row| row.get(0),
        )
        .map_err(to_msg)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM history_items
              WHERE content LIKE ?1 ESCAPE '\\' {filter}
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
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM history_items WHERE id = ?1"),
        params![id],
        row_to_item,
    )
    .optional()
    .map_err(to_msg)
}

fn set_pinned(conn: &Connection, id: i64, pinned: bool) -> Result<usize, String> {
    conn.execute(
        "UPDATE history_items SET is_pinned = ?1 WHERE id = ?2",
        params![i64::from(pinned), id],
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

fn counts(conn: &Connection) -> Result<(i64, i64), String> {
    conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(is_pinned), 0) FROM history_items",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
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

/// 只读查询，供自检在重开数据库后验证持久化。
pub fn load(conn: &Connection, id: i64) -> rusqlite::Result<Option<HistoryItem>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM history_items WHERE id = ?1"),
        params![id],
        row_to_item,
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

    #[test]
    fn dedup_updates_instead_of_inserting() {
        let mut conn = memory_db();
        let first = upsert(&mut conn, "你好").unwrap();
        let second = upsert(&mut conn, "你好").unwrap();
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
        let text = "  第一行\r\n第二行\temoji 🙂  ";
        upsert(&mut conn, text).unwrap();
        let id = count(&conn).unwrap();
        let stored = get(&conn, id).unwrap().unwrap();
        assert_eq!(stored.content, text);
    }

    #[test]
    fn trim_keeps_pinned_and_newest() {
        let mut conn = memory_db();
        conn.execute("UPDATE settings SET value='2' WHERE key='capacity'", [])
            .unwrap();
        for text in ["a", "b", "c", "d"] {
            upsert(&mut conn, text).unwrap();
        }
        let Reply::Items { items: hits, .. } = search(&conn, "d", 0, 10, false).unwrap() else {
            panic!("unexpected reply");
        };
        let pinned_id = hits[0].id;
        set_pinned(&conn, pinned_id, true).unwrap();
        upsert(&mut conn, "e").unwrap();

        let Reply::Items { items, .. } = list(&conn, 0, 10, false).unwrap() else {
            panic!("unexpected reply");
        };
        let contents: Vec<_> = items.iter().map(|i| i.content.as_str()).collect();
        // 容量 2 只约束非置顶：置顶的 d 保留，非置顶保留最新的 e、c。
        assert_eq!(contents, vec!["d", "e", "c"]);
        assert!(items[0].is_pinned);
    }

    #[test]
    fn pages_and_pinned_filter_report_totals() {
        let mut conn = memory_db();
        for text in ["a", "b", "c"] {
            upsert(&mut conn, text).unwrap();
        }

        let Reply::Items { items, total } = list(&conn, 1, 1, false).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 3);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "b");

        let Reply::Items { items: hits, .. } = search(&conn, "b", 0, 10, false).unwrap() else {
            panic!("unexpected reply");
        };
        set_pinned(&conn, hits[0].id, true).unwrap();

        let Reply::Items { items, total } = list(&conn, 0, 10, true).unwrap() else {
            panic!("unexpected reply");
        };
        assert_eq!(total, 1);
        assert_eq!(items[0].content, "b");
        assert_eq!(counts(&conn).unwrap(), (3, 1));
    }

    #[test]
    fn search_escapes_wildcards() {
        let mut conn = memory_db();
        upsert(&mut conn, "100% done").unwrap();
        upsert(&mut conn, "100x done").unwrap();
        let Reply::Items { items: hits, .. } = search(&conn, "%", 0, 10, false).unwrap() else {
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
        upsert(&mut conn, "迁移内容").unwrap();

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
