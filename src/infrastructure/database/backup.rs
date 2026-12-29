//! 备份使用独立数据库快照，恢复只导入 ClipShelf 的表数据。
//! 旧版本（v1~v7）备份在恢复准备阶段会自动通过 `migrate` 升级为 Schema v8 冷热双表。

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use tempfile::{Builder, TempDir, TempPath};

use super::{SCHEMA_VERSION, migrate, to_msg, vacuum_into};

const TABLES: [(&str, &str); 4] = [
    (
        "history_items",
        "id, kind, content, content_hash, image_png, thumb_png, image_width, image_height, \
         byte_size, created_at, last_copied_at, copy_count, is_pinned, is_favorite, source_exe, \
         phrase_name, file_count, first_path, can_preview",
    ),
    ("history_payloads", "item_id, text_content, image_png"),
    ("settings", "key, value"),
    ("excluded_apps", "path_key, path"),
];

pub struct PreparedRestore {
    pub source: PathBuf,
    pub records: i64,
    directory: TempDir,
}

pub(super) fn export(conn: &Connection, target: &Path) -> Result<(), String> {
    if target.try_exists().map_err(|err| err.to_string())? {
        return Err("该文件已存在，请为备份使用新的文件名".into());
    }
    let snapshot = snapshot_file(conn, parent(target), ".clipshelf-export-")?;
    snapshot.persist_noclobber(target).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            "该文件已存在，请为备份使用新的文件名".into()
        } else {
            format!("无法保存备份文件：{}", err.error)
        }
    })
}

pub(super) fn prepare_restore(source: PathBuf, live: &Path) -> Result<PreparedRestore, String> {
    if !source.is_file() {
        return Err("请选择一个 ClipShelf 数据库备份文件".into());
    }
    if same_file::is_same_file(&source, live).map_err(|err| err.to_string())? {
        return Err("选择的是正在使用的数据库，请选择备份文件".into());
    }

    let input = open_existing(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_version(&input)?;
    let directory = Builder::new()
        .prefix(".clipshelf-restore-")
        .tempdir_in(parent(live))
        .map_err(|err| format!("无法创建恢复临时目录：{err}"))?;
    let database_path = directory.path().join("snapshot.db");
    vacuum_into(&input, &database_path)?;
    let staged = open_existing(&database_path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    check_version(&staged)?;
    migrate(&staged).map_err(to_msg)?;
    check_schema(&staged)?;
    let records = super::count(&staged)?;

    Ok(PreparedRestore {
        source,
        records,
        directory,
    })
}

pub(super) fn restore(backup: PreparedRestore, live: &Path) -> Result<PathBuf, String> {
    let directory = backup.directory;
    let database_path = directory.path().join("snapshot.db");
    let mut writer = open_existing(live, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    writer
        .pragma_update(None, "synchronous", "FULL")
        .map_err(to_msg)?;
    writer
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(to_msg)?;
    let source = database_path
        .to_str()
        .ok_or("备份临时路径不是有效的 Unicode")?;
    writer
        .execute("ATTACH DATABASE ?1 AS recovery", [source])
        .map_err(to_msg)?;
    let tx = writer
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(to_msg)?;

    // 持有写事务期间，另一条连接在 WAL 中仍能读取当前版本作为恢复前备份。
    let reader = open_existing(live, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let previous = snapshot_file(&reader, parent(live), "history-before-restore-")?;
    drop(reader);

    for (table, columns) in TABLES {
        tx.execute_batch(&format!(
            "DELETE FROM main.{table};
             INSERT INTO main.{table} ({columns}) SELECT {columns} FROM recovery.{table};"
        ))
        .map_err(to_msg)?;
    }
    let previous = previous
        .keep()
        .map_err(|err| format!("无法保留恢复前的备份：{err}"))?;
    tx.commit().map_err(to_msg)?;
    drop(writer);
    drop(directory);
    Ok(previous)
}

fn snapshot_file(conn: &Connection, dir: &Path, prefix: &str) -> Result<TempPath, String> {
    let path = Builder::new()
        .prefix(prefix)
        .suffix(".db")
        .tempfile_in(dir)
        .map_err(|err| format!("无法创建备份文件：{err}"))?
        .into_temp_path();
    vacuum_into(conn, &path)?;
    OpenOptions::new()
        .write(true)
        .open(&path)
        .and_then(|file| file.sync_all())
        .map_err(|err| format!("无法写入备份文件：{err}"))?;
    Ok(path)
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn open_existing(path: &Path, flags: OpenFlags) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(path, flags).map_err(to_msg)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(to_msg)?;
    conn.pragma_update(None, "trusted_schema", "OFF")
        .map_err(to_msg)?;
    Ok(conn)
}

fn check_version(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(to_msg)?;
    if version > SCHEMA_VERSION {
        return Err("备份来自更新版本的 ClipShelf，请升级后再恢复".into());
    }
    if version < 1 {
        return Err("文件不是可恢复的 ClipShelf 数据库".into());
    }
    Ok(())
}

fn check_schema(conn: &Connection) -> Result<(), String> {
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(to_msg)?;
    if integrity != "ok" {
        return Err("备份未通过数据库完整性检查".into());
    }
    for (table, columns) in TABLES {
        let valid_table: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_list
                           WHERE schema = 'main' AND name = ?1 AND type = 'table')",
                [table],
                |row| row.get(0),
            )
            .map_err(to_msg)?;
        if !valid_table
            || conn
                .prepare(&format!("SELECT {columns} FROM main.{table} LIMIT 0"))
                .is_err()
        {
            return Err("文件缺少 ClipShelf 备份所需的表或字段".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{HistorySummary, ItemKind};
    use crate::infrastructure::database::{self, ImagePayload, NewItem, Reply};

    fn insert(conn: &mut Connection, item: NewItem) -> HistorySummary {
        let Reply::Upserted { item, .. } =
            database::upsert(conn, item, Some(r"C:\Windows\notepad.exe")).unwrap()
        else {
            panic!("unexpected reply");
        };
        item
    }

    #[test]
    fn backup_captures_wal_and_restores_history_settings_and_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("history.db");
        let exported = dir.path().join("exported.db");
        let mut live = database::open(&live_path).unwrap();
        live.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        let raw_text = "备份中的文字\r\n第二行";
        let text = insert(&mut live, NewItem::Text(raw_text.into()));
        insert(&mut live, NewItem::Text(raw_text.into()));
        database::set_pinned(&live, text.id, true).unwrap();
        database::set_favorite(&live, text.id, true).unwrap();
        database::set_phrase_name(&live, text.id, "备份名称").unwrap();
        let png = include_bytes!("../../../docs/brand/assets/export/icon-16.png").to_vec();
        let image = insert(
            &mut live,
            NewItem::Image(ImagePayload {
                png: Some(png.clone()),
                thumbnail: png.clone(),
                width: 16,
                height: 16,
            }),
        );
        database::set_setting(&live, "appearance", "dark").unwrap();
        let excluded = r"C:\Apps\Vault.exe";
        database::set_app_excluded(&live, excluded, true).unwrap();
        export(&live, &exported).unwrap();

        let prepared = prepare_restore(exported.clone(), &live_path).unwrap();
        assert_eq!(prepared.records, 2);
        std::fs::remove_file(exported).unwrap();

        database::clear(&live, true).unwrap();
        let replacement = insert(&mut live, NewItem::Text("恢复前的文字".into()));
        database::set_setting(&live, "appearance", "light").unwrap();
        database::set_app_excluded(&live, excluded, false).unwrap();
        let safety_path = restore(prepared, &live_path).unwrap();

        let restored = database::get(&live, text.id).unwrap().unwrap();
        assert_eq!(restored.kind, ItemKind::Text);
        assert_eq!(restored.content, raw_text);
        assert_eq!(restored.copy_count, 2);
        assert_eq!(restored.source_exe, text.source_exe);
        assert!(restored.is_pinned && restored.is_favorite);
        assert_eq!(restored.phrase_name.as_deref(), Some("备份名称"));
        let restored_image = database::get(&live, image.id).unwrap().unwrap();
        assert_eq!(restored_image.image.as_deref(), Some(png.as_slice()));
        assert_eq!(restored_image.thumbnail.as_deref(), Some(png.as_slice()));
        assert_eq!(
            database::get_setting(&live, "appearance")
                .unwrap()
                .as_deref(),
            Some("dark")
        );
        assert_eq!(database::excluded_apps(&live).unwrap(), [excluded]);

        let safety = open_existing(&safety_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_eq!(database::count(&safety).unwrap(), 1);
        assert_eq!(
            database::get(&safety, replacement.id)
                .unwrap()
                .unwrap()
                .content,
            "恢复前的文字"
        );
        assert_eq!(
            database::get_setting(&safety, "appearance")
                .unwrap()
                .as_deref(),
            Some("light")
        );
        assert!(database::excluded_apps(&safety).unwrap().is_empty());
    }

    #[test]
    fn rejects_overwriting_exports_and_invalid_restore_sources() {
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("history.db");
        let source = dir.path().join("other.db");
        let live = database::open(&live_path).unwrap();
        std::fs::write(&source, b"unrelated file").unwrap();
        assert!(export(&live, &source).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"unrelated file");
        assert!(prepare_restore(source.clone(), &live_path).is_err());
        assert!(prepare_restore(live_path.clone(), &live_path).is_err());

        std::fs::remove_file(&source).unwrap();
        let newer = database::open(&source).unwrap();
        newer
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        assert!(prepare_restore(source.clone(), &live_path).is_err());
        newer
            .pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
        newer.execute_batch("DROP TABLE history_items").unwrap();
        assert!(prepare_restore(source, &live_path).is_err());
    }

    #[test]
    fn restore_migrates_legacy_v5_and_v7_snapshots_without_modifying_original() {
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("history.db");
        let source = dir.path().join("version-five.db");
        let live = database::open(&live_path).unwrap();

        // 构造真实的旧版 v5 单表数据库（原文与原图仍在 history_items 内）。
        let old = Connection::open(&source).unwrap();
        old.execute_batch(
            "CREATE TABLE history_items (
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
                 copy_count      INTEGER NOT NULL DEFAULT 1,
                 is_pinned       INTEGER NOT NULL DEFAULT 0,
                 is_favorite     INTEGER NOT NULL DEFAULT 0,
                 source_exe      TEXT
             );
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings(key, value) VALUES ('capacity', '1000');
             INSERT INTO history_items(kind, content, content_hash, created_at, last_copied_at)
                 VALUES (0, '来自旧版本\r\n完整正文', 'legacy-hash', 1, 1);
             PRAGMA user_version = 5;",
        )
        .unwrap();

        let prepared = prepare_restore(source, &live_path).unwrap();
        assert_eq!(prepared.records, 1);
        restore(prepared, &live_path).unwrap();
        let restored = database::get(&live, 1).unwrap().unwrap();
        assert_eq!(restored.content, "来自旧版本\r\n完整正文");
        assert!(restored.phrase_name.is_none());
        let Reply::Items { items, .. } =
            database::list(&live, 0, 10, database::Scope::All).unwrap()
        else {
            panic!("unexpected reply");
        };
        assert_eq!(items[0].preview, "来自旧版本 完整正文");

        let version: i64 = old
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
        assert!(database::excluded_apps(&old).is_err());
    }

    #[test]
    fn failed_restore_rolls_back_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("history.db");
        let exported = dir.path().join("exported.db");
        let mut live = database::open(&live_path).unwrap();
        insert(&mut live, NewItem::Text("备份记录".into()));
        export(&live, &exported).unwrap();
        let prepared = prepare_restore(exported, &live_path).unwrap();

        database::clear(&live, true).unwrap();
        let current = insert(&mut live, NewItem::Text("当前记录".into()));
        live.execute_batch(
            "CREATE TRIGGER reject_insert BEFORE INSERT ON history_items
             BEGIN SELECT raise(ABORT, 'simulated write failure'); END;",
        )
        .unwrap();
        assert!(restore(prepared, &live_path).is_err());
        assert_eq!(database::count(&live).unwrap(), 1);
        assert_eq!(
            database::get(&live, current.id).unwrap().unwrap().content,
            "当前记录"
        );
    }
}
