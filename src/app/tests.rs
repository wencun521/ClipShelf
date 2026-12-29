use super::*;

#[test]
fn appearance_setting_round_trip() {
    for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
        assert_eq!(
            appearance_from_setting(Some(appearance_setting_value(appearance))),
            appearance
        );
    }
}

#[test]
fn unknown_appearance_follows_system() {
    assert_eq!(appearance_from_setting(None), Appearance::System);
    assert_eq!(appearance_from_setting(Some("sepia")), Appearance::System);
}

#[test]
fn always_on_top_setting_parses() {
    assert!(always_on_top_from_setting(Some("1")));
    assert!(!always_on_top_from_setting(Some("0")));
    assert!(!always_on_top_from_setting(None));
}

fn with_test_app(id: &str, test: impl FnOnce(&mut HistoryApp)) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.db");
    let connection = database::open(&path).unwrap();
    let (commands, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || database::run(connection, path, receiver));
    let (_, events) = std::sync::mpsc::channel();
    let cpui_desktop::Acquired::Held(instance) = SingleInstance::acquire(id).unwrap() else {
        panic!("test instance should be available");
    };
    let mut app = HistoryApp::new(Setup {
        session: Session::new(commands),
        events,
        instance,
        shortcuts: GlobalShortcuts::new(id).unwrap(),
        shortcut: Shortcut::parse(DEFAULT_SHORTCUT).unwrap(),
        shortcut_error: None,
        appearance: Appearance::System,
        always_on_top: false,
    });
    test(&mut app);
    drop(app);
    worker.join().unwrap();
}

#[test]
fn main_window_hides_on_focus_loss_only_when_enabled() {
    with_test_app("com.local.clipboard-history-focus-test", check_hide_on_blur);
}

fn check_hide_on_blur(app: &mut HistoryApp) {
    let mut context = cpui::Context::new(cpui::Theme::light());
    let mut target = cpui::Offscreen::new(440.0, 640.0, 1.0).unwrap();
    let mut hides = |app: &mut HistoryApp, focused| {
        context.set_window_focused(focused);
        context.frame(&mut target, app);
        std::mem::take(&mut app.hide_requested)
    };

    assert!(!hides(app, true));
    assert!(!hides(app, false));
    app.apply_hide_on_blur(true);
    assert_eq!(
        app.session
            .setting(HIDE_ON_BLUR_SETTING)
            .unwrap()
            .as_deref(),
        Some("1")
    );
    assert!(!hides(app, false));
    assert!(!hides(app, true));
    assert!(hides(app, false));
    assert!(!hides(app, false));

    assert!(!hides(app, true));
    app.pending_image_save = Some(1);
    assert!(!hides(app, false));
    app.pending_image_save = None;
    assert!(!hides(app, true));
    assert!(hides(app, false));

    app.apply_hide_on_blur(false);
    assert!(!hides(app, true));
    assert!(!hides(app, false));
}

#[test]
fn reopening_history_returns_keyboard_focus_to_search() {
    with_test_app("com.local.clipboard-history-search-test", |app| {
        app.acknowledge_privacy();
        let mut context = cpui::Context::new(cpui::Theme::light());
        let mut target = cpui::Offscreen::new(440.0, 640.0, 1.0).unwrap();
        assert!(context.frame(&mut target, app).ime);
        context.input.push_key(cpui::Key::Tab);
        assert!(!context.frame(&mut target, app).ime);

        cpui::doctest::update(|control| app.show_window(control));
        assert!(context.frame(&mut target, app).ime);
        context.input.text.push_str("剪贴板");
        context.frame(&mut target, app);
        assert_eq!(app.query, "剪贴板");
    });
}

#[test]
fn ordinary_text_notes_can_be_edited_from_the_menu_and_detail() {
    with_test_app("com.local.clipboard-history-note-test", |app| {
        use crate::domain::ClipboardCapture;

        app.acknowledge_privacy();
        app.session
            .upsert(&ClipboardCapture::Text("原始正文".into()), None)
            .unwrap();
        app.refresh();

        let mut theme = cpui::Theme::light();
        theme.motion = 0.0;
        let mut context = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(345.0, 440.0, 1.0).unwrap();
        context.input.pointer = Some((135.0, 160.0));
        context.frame(&mut target, app);
        context.input.secondary = true;
        context.frame(&mut target, app);
        context.frame(&mut target, app);
        click_history_control(&mut context, &mut target, app, "添加备注");
        assert!(context.frame(&mut target, app).ime);
        context.input.text.push_str("地址");
        context.frame(&mut target, app);
        context.input.push_key(cpui::Key::Enter);
        context.frame(&mut target, app);
        assert!(app.note_editor.is_none());
        assert_eq!(app.rows[0].phrase_name.as_deref(), Some("地址"));

        context.input.command = true;
        context.input.push_key(cpui::Key::Enter);
        context.frame(&mut target, app);
        context.input.command = false;
        context.frame(&mut target, app);
        assert!(app.detail_open);
        click_history_control(&mut context, &mut target, app, "编辑备注");
        assert!(context.frame(&mut target, app).ime);
        context.input.push_key(cpui::Key::Escape);
        context.frame(&mut target, app);
        assert!(app.note_editor.is_none());
        assert!(app.detail_open);

        click_history_control(&mut context, &mut target, app, "编辑备注");
        assert!(context.frame(&mut target, app).ime);
        assert_eq!(app.note_editor.as_ref().unwrap().draft, "地址");
        context.input.push_key(cpui::Key::Home);
        context.frame(&mut target, app);
        context.input.text.push_str("收货");
        context.frame(&mut target, app);
        context.input.push_key(cpui::Key::Enter);
        context.frame(&mut target, app);
        assert!(app.note_editor.is_none());
        assert!(app.detail_open);
        assert_eq!(
            app.detail_item.as_ref().unwrap().phrase_name.as_deref(),
            Some("收货地址")
        );
        context.input.push_key(cpui::Key::Escape);
        context.frame(&mut target, app);
        assert!(!app.detail_open);

        cpui::doctest::update(|control| app.show_window(control));
        assert!(context.frame(&mut target, app).ime);
        context.input.text.push_str("收货");
        context.frame(&mut target, app);
        assert_eq!(app.total, 1);
        assert_eq!(app.items[0].content, "原始正文");
    });
}

#[test]
fn image_and_file_details_support_notes_and_actions_at_minimum_width() {
    with_test_app("com.local.clipboard-history-detail-test", |app| {
        use crate::domain::ClipboardCapture;

        app.acknowledge_privacy();
        app.session
            .upsert(
                &ClipboardCapture::Image(
                    include_bytes!("../../docs/brand/assets/export/icon-128.png").to_vec(),
                ),
                None,
            )
            .unwrap();
        app.session
            .upsert(
                &ClipboardCapture::Files(vec![r"C:\示例\项目清单.txt".into()]),
                None,
            )
            .unwrap();

        let mut theme = cpui::Theme::light();
        theme.motion = 0.0;
        for (filter, labels, note) in [
            (Filter::Images, ["复制图片", "另存为…"], "参考截图"),
            (Filter::Files, ["复制路径", "打开位置"], "交付资料"),
        ] {
            app.filter = filter;
            app.refresh();
            let mut context = cpui::Context::new(theme);
            let mut target = cpui::Offscreen::new(345.0, 440.0, 1.0).unwrap();
            context.frame(&mut target, app);
            context.input.command = true;
            context.input.push_key(cpui::Key::Enter);
            context.frame(&mut target, app);
            context.input.command = false;
            context.frame(&mut target, app);
            assert!(app.detail_open);
            click_history_control(&mut context, &mut target, app, "添加备注");
            assert!(context.frame(&mut target, app).ime);
            context.input.text.push_str(note);
            context.frame(&mut target, app);
            context.input.push_key(cpui::Key::Enter);
            context.frame(&mut target, app);
            assert!(app.note_editor.is_none());
            assert_eq!(app.rows[0].phrase_name.as_deref(), Some(note));
            let (items, total) = app.session.search(note, 0, 10, filter.scope()).unwrap();
            assert_eq!(total, 1);
            assert_eq!(items[0].id, app.rows[0].id);
            for label in labels {
                let bounds = context
                    .accessibility()
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .and_then(|(_, node)| node.bounds())
                    .unwrap_or_else(|| panic!("missing control: {label}"));
                assert!(
                    bounds.x0 >= 0.0 && bounds.x1 <= 345.0,
                    "{label}: {bounds:?}"
                );
            }
            if filter == Filter::Images {
                let output = click_history_control(&mut context, &mut target, app, "另存为…");
                let (request, _) = output.file_dialog.expect("image save dialog");
                context.input.file_dialog = Some((request, Vec::new()));
                context.frame(&mut target, app);
                assert!(app.detail_open);
                assert!(app.pending_image_save.is_none());
            }
            click_history_control(&mut context, &mut target, app, "关闭");
            assert!(!app.detail_open);
        }
    });
}

fn click_history_control(
    context: &mut cpui::Context,
    target: &mut cpui::Offscreen,
    app: &mut HistoryApp,
    label: &str,
) -> cpui::FrameOutput {
    let bounds = context
        .accessibility()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .and_then(|(_, node)| node.bounds())
        .unwrap_or_else(|| panic!("missing control: {label}"));
    context.input.pointer = Some((
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    ));
    context.input.pressed = true;
    context.frame(target, app);
    context.input.released = true;
    context.frame(target, app)
}

#[test]
fn timed_pause_can_be_extended_or_resumed_early() {
    with_test_app("com.local.clipboard-history-pause-test", |app| {
        let waker = Waker::new(|| {});
        app.apply_timed_pause_minutes(5);
        app.pause_for(waker.clone());
        let first_deadline = app.pause_timer.as_ref().unwrap().at;
        app.apply_timed_pause_minutes(15);
        assert_eq!(app.pause_timer.as_ref().unwrap().at, first_deadline);
        app.pause_for(waker.clone());
        let deadline = app.pause_timer.as_ref().unwrap().at;

        app.expire_pause(first_deadline);
        assert!(app.paused);
        app.expire_pause(deadline);
        assert!(!app.paused);
        assert_eq!(app.resumed_at, Some(deadline));

        app.pause_for(waker.clone());
        app.cancel_timed_pause();
        assert!(!app.paused);
        assert!(app.pause_timer.is_none());

        app.pause_for(waker.clone());
        app.apply_timed_pause_enabled(false);
        app.pause_for(waker);
        assert!(!app.paused);
        assert!(app.pause_timer.is_none());
        assert_eq!(
            app.session
                .setting(TIMED_PAUSE_ENABLED_SETTING)
                .unwrap()
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            app.session
                .setting(TIMED_PAUSE_MINUTES_SETTING)
                .unwrap()
                .as_deref(),
            Some("15")
        );

        app.toggle_pause();
        app.cancel_timed_pause();
        assert!(app.paused);
    });
}

#[test]
fn file_rows_show_the_type_and_name() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("empty.txt");
    std::fs::write(&file, []).unwrap();
    let folder = sample_item(ItemKind::Files, dir.path().to_str().unwrap());
    let file = sample_item(ItemKind::Files, file.to_str().unwrap());
    assert_eq!(RowView::from_item(&folder).type_label, "文件夹");
    let row = RowView::from_item(&file);
    assert_eq!(row.type_label, "文件");
    assert_eq!(row.preview, "empty.txt");
}

fn sample_item(kind: ItemKind, content: &str) -> HistoryItem {
    HistoryItem {
        id: 1,
        kind,
        content: content.into(),
        phrase_name: None,
        source_exe: None,
        image_width: 1600,
        image_height: 900,
        thumbnail: None,
        image: None,
        created_at: 0,
        last_copied_at: 0,
        copy_count: 1,
        is_pinned: false,
        is_favorite: false,
    }
}

#[test]
fn image_rows_without_a_thumbnail_show_a_placeholder() {
    let row = RowView::from_item(&sample_item(ItemKind::Image, "图片 1600 × 900"));
    assert_eq!(row.type_label, "图片");
    assert_eq!(row.preview, "缩略图不可用");
    assert!(!row.time.is_empty());
}
