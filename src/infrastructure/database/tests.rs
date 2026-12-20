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
                item: a,
                is_new: true,
                ..
            },
            Reply::Upserted {
                item: b,
                is_new: false,
                ..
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
    .unwrap() else {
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
    .unwrap() else {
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
    .unwrap() else {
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
        .query_row(
            "SELECT byte_size FROM history_items WHERE id = 1",
            [],
            |row| row.get(0),
        )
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
    conn.execute(
        "UPDATE history_items SET created_at = ?1, last_copied_at = ?1",
        [old],
    )
    .unwrap();
    conn.execute(
        "UPDATE history_items SET is_pinned = 1 WHERE content = 'pinned'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE history_items SET is_favorite = 1 WHERE content = 'favorite'",
        [],
    )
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

    let Reply::Items { items, total } = search(&conn, "%_", 0, 1, Scope::All).unwrap() else {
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
