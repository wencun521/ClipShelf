//! 设置页：左侧分类导航，右侧设置区。

use std::path::Path;

use cpui::{Appearance, FileDialog, FileDialogOutcome, IconName, Key, KeyCode, Shortcut, Ui};

use crate::app::{
    Action, CAPACITY_MAX, CAPACITY_MIN, HistoryApp, SettingsSection, TIMED_PAUSE_RANGE,
};
use crate::infrastructure::database;

impl HistoryApp {
    /// 录制中先于其它控件读取按键：Esc 取消录制，而不是返回历史页。
    pub(crate) fn capture_shortcut(&mut self, ui: &mut Ui<'_>) {
        if !self.capturing_shortcut {
            return;
        }
        if ui.take_key(Key::Escape) {
            self.cancel_capture();
            return;
        }
        let pressed: Vec<Shortcut> = ui.input().shortcuts.clone();
        for shortcut in pressed {
            if matches!(shortcut.key, KeyCode::Named(Key::Escape)) {
                continue;
            }
            if !has_modifier_or_function_key(shortcut) {
                self.shortcut_status = "组合键需要包含 Ctrl、Alt，或使用 F1–F12。".into();
                continue;
            }
            self.apply_shortcut(shortcut);
            // 选中的命名键不再传递给页面里的按钮，避免 Enter 等顺带触发操作。
            if let KeyCode::Named(key) = shortcut.key {
                ui.take_key(key);
            }
            return;
        }
    }

    pub(crate) fn settings_page(&mut self, ui: &mut Ui<'_>) {
        let mut leave = false;
        if self.capturing_shortcut {
            self.capture_shortcut(ui);
        } else if !ui.is_dialog_open("clear")
            && !ui.is_dialog_open("restore-backup")
            && !ui.is_dialog_open("retention")
            && ui.take_key(Key::Escape)
        {
            // 确认弹层打开时，Esc 留给弹层关闭。
            leave = true;
        }
        if self.settings_header(ui) {
            leave = true;
        }

        let theme = ui.theme();
        let mut nav_theme = theme;
        // CPUI 侧边栏用 theme.muted 绘制选中与悬停底色。面板本身已是 muted，
        // 给条目混入少量强调色后选中态才有可辨识的颜色变化。
        nav_theme.muted = theme.muted.mix(theme.accent, 0.18);
        let capturing = self.capturing_shortcut;
        let shortcut = self.shortcut.to_string();
        let status = self.shortcut_status.clone();
        let mut section = self.settings_section;
        let mut capacity = self.capacity;
        let capacity_status = self.capacity_status.clone();
        let mut retention_days = self.retention_days;
        let mut change_retention = false;
        let mut autostart = self.autostart;
        let autostart_status = self.autostart_status.clone();
        let mut appearance = self.appearance;
        let appearance_status = self.appearance_status.clone();
        let mut hide_on_blur = self.hide_on_blur;
        let mut timed_pause_enabled = self.timed_pause_enabled;
        let mut timed_pause_minutes = ui.local_mut(
            "timed-pause-minutes",
            || self.timed_pause_minutes,
            |minutes| *minutes,
        );
        let mut change_timed_pause_enabled = false;
        let mut save_timed_pause_minutes = false;
        let mut cancel_timed_pause = false;
        let storage_path = self.storage_path.clone();
        let storage_locked = self.storage_locked;
        let storage_status = self.storage_status.clone();
        let at_default_storage = storage_path == database::default_db_path().display().to_string();
        let stats = self.stats;
        let (mut begin, mut cancel, mut reset) = (false, false, false);
        let (mut save_capacity, mut toggle_autostart) = (false, false);
        let mut save_appearance = false;
        let mut save_hide_on_blur = false;
        let (mut pick_folder, mut reset_location) = (false, false);
        let (mut export_backup, mut choose_restore) = (false, false);
        let mut pick_excluded_app = false;
        let mut remove_excluded_app = None;

        let narrow = ui.window_size().0 < 520.0;
        ui.row().w_fill().fill().children(|ui| {
            ui.column()
                .w(168)
                .h_fill()
                .px(8)
                .py(10)
                .gap(2)
                .bg(theme.muted)
                .children(|ui| {
                    ui.with_theme(nav_theme, |ui| {
                        ui.sidebar_label("设置");
                        ui.sidebar_item(&mut section, SettingsSection::Shortcut, "快捷键")
                            .icon(IconName::Keyboard);
                        ui.sidebar_item(&mut section, SettingsSection::Recording, "记录")
                            .icon(IconName::Clipboard);
                        ui.sidebar_item(&mut section, SettingsSection::ExcludedApps, "应用排除")
                            .icon(IconName::Pause);
                        ui.sidebar_item(&mut section, SettingsSection::Capacity, "容量")
                            .icon(IconName::Database);
                        ui.sidebar_item(&mut section, SettingsSection::Storage, "存储")
                            .icon(IconName::HardDrive);
                        ui.sidebar_item(&mut section, SettingsSection::Startup, "启动")
                            .icon(IconName::Power);
                        ui.sidebar_item(&mut section, SettingsSection::Appearance, "外观")
                            .icon(IconName::Contrast);
                        ui.sidebar_item(&mut section, SettingsSection::About, "关于")
                            .icon(IconName::Info);
                    });
                    ui.spacer();
                });
            ui.column().w(1).h_fill().bg(theme.border).children(|_| {});

            ui.scroll().fill().px(if narrow { 14 } else { 22 }).py(18).children(|ui| {
                ui.column().w_fill().max_w(560).gap(14).children(|ui| {
                    match section {
                        SettingsSection::Shortcut => {
                            ui.text("快捷键").text_size(18).font_semibold();
                            ui.text(
                                "在任何窗口按下组合键即可打开历史，需要包含 Ctrl、Alt 或使用 F1–F12。",
                            )
                            .muted()
                            .text_sm();

                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                let background = if capturing {
                                    theme.accent.mix(theme.background, 0.88)
                                } else {
                                    theme.muted
                                };
                                ui.row()
                                    .h(38)
                                    .min_w(150)
                                    .px(12)
                                    .items_center()
                                    .rounded_md()
                                    .bordered()
                                    .bg(background)
                                    .children(|ui| {
                                        if capturing {
                                            ui.text("请按下组合键…")
                                                .text_color(theme.accent)
                                                .font_semibold();
                                        } else {
                                            for (index, part) in shortcut.split('+').enumerate() {
                                                if index > 0 {
                                                    ui.text("+").muted().text_sm();
                                                }
                                                ui.kbd(part);
                                            }
                                        }
                                    });
                                ui.spacer();
                                if capturing {
                                    if ui.button("取消录制").small().ghost().clicked() {
                                        cancel = true;
                                    }
                                } else if ui.button("更改").small().outline().clicked() {
                                    begin = true;
                                }
                            });

                            if !status.is_empty() {
                                ui.text(&status).text_sm().text_color(theme.warning);
                            }

                            ui.separator();

                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                if ui
                                    .button("恢复默认")
                                    .icon(IconName::RotateCcw)
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    reset = true;
                                }
                                ui.spacer();
                                ui.text("默认 Ctrl+Shift+V").muted().text_sm();
                            });

                            ui.text("历史列表中按 Shift+Enter 可粘贴到原窗口。")
                                .muted()
                                .text_sm();
                        }
                        SettingsSection::Recording => {
                            ui.text("记录").text_size(18).font_semibold();
                            change_timed_pause_enabled = ui
                                .switch(&mut timed_pause_enabled, "在托盘菜单启用定时暂停")
                                .changed();
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text("暂停时长");
                                ui.row().w(94).children(|ui| {
                                    ui.number_input(&mut timed_pause_minutes, TIMED_PAUSE_RANGE)
                                        .aria_label("暂停分钟数");
                                });
                                ui.text("分钟").muted();
                                ui.spacer();
                                save_timed_pause_minutes = ui.button("保存").small().primary().clicked();
                            });
                            ui.text("时长适用于下一次定时暂停。关闭开关会取消正在进行的定时暂停并恢复记录。")
                                .muted().text_sm();
                            if self.timed_pause_active() {
                                cancel_timed_pause = ui.button("取消定时暂停并恢复记录")
                                    .small().outline().clicked();
                            }
                            if !self.timed_pause_status.is_empty() {
                                ui.text(&self.timed_pause_status).text_sm().text_color(theme.accent);
                            }
                        }
                        SettingsSection::ExcludedApps => {
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                ui.text("应用排除").text_size(18).font_semibold();
                                ui.spacer();
                                if ui.button("添加应用…").small().outline().clicked() {
                                    pick_excluded_app = true;
                                }
                            });
                            ui.text("跳过这些应用之后复制的内容。也可以在历史记录的右键菜单中添加来源应用。")
                                .muted()
                                .text_sm();
                            if self.excluded_apps.is_empty() {
                                ui.text("还没有排除任何应用").muted().text_sm();
                            }
                            for (index, path) in self.excluded_apps.iter().enumerate() {
                                let name = Path::new(path).file_stem().and_then(|name| name.to_str())
                                    .unwrap_or(path);
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.column().w_fill().gap(3).children(|ui| {
                                        ui.text(name).w_fill().truncate().font_semibold();
                                        ui.text(path).w_fill().truncate().muted().text_sm().tooltip(path);
                                    });
                                    if ui.button("移除").small().ghost()
                                        .aria_label(format_args!("恢复记录 {name}"))
                                        .clicked()
                                    {
                                        remove_excluded_app = Some(index);
                                    }
                                });
                            }
                            if !self.excluded_apps_status.is_empty() {
                                ui.text(&self.excluded_apps_status).text_sm().text_color(theme.accent);
                            }
                        }
                        SettingsSection::Capacity => {
                            ui.text("容量").text_size(18).font_semibold();
                            ui.text("超过上限时优先清理最旧的非置顶、非收藏记录，置顶和收藏记录不参与清理。")
                                .muted()
                                .text_sm();

                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.row().w(150).children(|ui| {
                                    ui.number_input(&mut capacity, CAPACITY_MIN..=CAPACITY_MAX)
                                        .step(100);
                                });
                                ui.text("条").muted().text_sm();
                                ui.spacer();
                                if ui.button("保存").small().primary().clicked() {
                                    save_capacity = true;
                                }
                            });

                            if !capacity_status.is_empty() {
                                ui.text(&capacity_status)
                                    .text_sm()
                                    .text_color(theme.accent);
                            }

                            ui.separator();

                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.text("当前记录").font_semibold();
                                ui.spacer();
                                ui.text(format_args!("{} 条 · 置顶 {}", stats.total, stats.pinned))
                                    .muted()
                                    .text_sm();
                            });
                            ui.text("默认 1,000 条。保存后立即按新上限清理，操作不可撤销。")
                                .muted()
                                .text_sm();

                            ui.separator();
                            ui.text("保留期限").font_semibold();
                            change_retention = ui
                                .segmented(&mut retention_days)
                                .aria_label("历史记录保留期限")
                                .children(|group| {
                                    for (days, label) in database::RETENTION_OPTIONS {
                                        group.item(days, label);
                                    }
                                });
                            ui.text("按最后复制时间清理，保留置顶和收藏。")
                                .muted()
                                .text_sm();
                            if !self.retention_status.is_empty() {
                                ui.text(&self.retention_status).text_sm().text_color(theme.accent);
                            }
                        }
                        SettingsSection::Storage => {
                            ui.text("存储").text_size(18).font_semibold();
                            ui.text("历史记录保存在本机 SQLite 数据库，不上传网络。更改位置会迁移现有记录并立即切换。")
                                .muted()
                                .text_sm();

                            ui.text(&storage_path)
                                .text_sm()
                                .selectable()
                                .w_fill()
                                .truncate()
                                .tooltip(&storage_path);

                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                if ui
                                    .button("更改位置…")
                                    .small()
                                    .outline()
                                    .disabled(storage_locked)
                                    .clicked()
                                {
                                    pick_folder = true;
                                }
                                if ui
                                    .button("使用默认位置")
                                    .small()
                                    .ghost()
                                    .disabled(storage_locked || at_default_storage)
                                    .clicked()
                                {
                                    reset_location = true;
                                }
                            });

                            if storage_locked {
                                ui.text("当前由 CLIPBOARD_HISTORY_DB 环境变量指定，设置页不能修改。")
                                    .muted()
                                    .text_sm();
                            } else {
                                ui.text("建议使用本地磁盘；云同步目录可能造成数据库锁冲突。")
                                    .muted()
                                    .text_sm();
                            }
                            ui.separator();

                            ui.text("备份与恢复").font_semibold();
                            ui.text("备份包含历史和应用设置，未加密。恢复会替换当前数据，并在数据库同目录保留恢复前的备份。")
                                .muted()
                                .text_sm();
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                export_backup = ui.button("导出备份…").small().outline().clicked();
                                choose_restore = ui.button("恢复备份…").small().outline().clicked();
                            });
                            if !storage_status.is_empty() {
                                ui.text(&storage_status).w_fill().selectable().text_sm().text_color(theme.accent);
                            }

                            ui.separator();

                            ui.text("清空历史").font_semibold();
                            ui.text("删除所有非置顶记录，置顶记录和设置会保留。此操作无法撤销。")
                                .muted()
                                .text_sm();
                            ui.row().w_fill().items_center().children(|ui| {
                                if ui.button("清空非置顶记录…").small().danger().clicked() {
                                    ui.open_dialog("clear");
                                }
                                ui.spacer();
                                ui.text(format_args!("当前 {} 条 · 置顶 {}", stats.total, stats.pinned))
                                    .muted()
                                    .text_sm();
                            });
                        }
                        SettingsSection::Startup => {
                            ui.text("启动").text_size(18).font_semibold();
                            ui.text("登录 Windows 后自动在托盘运行，不弹出历史窗口。")
                                .muted()
                                .text_sm();

                            ui.row().w_fill().items_center().children(|ui| {
                                if ui.switch(&mut autostart, "开机启动").changed() {
                                    toggle_autostart = true;
                                }
                                ui.spacer();
                                ui.text("默认关闭").muted().text_sm();
                            });

                            if !autostart_status.is_empty() {
                                ui.text(&autostart_status)
                                    .text_sm()
                                    .text_color(theme.accent);
                            }

                            ui.separator();

                            ui.text("写入当前用户的启动项，不需要管理员权限，也不会改动其他启动项。")
                                .muted()
                                .text_sm();
                        }
                        SettingsSection::Appearance => {
                            ui.text("外观").text_size(18).font_semibold();
                            ui.text("选择界面主题，切换后立即生效；跟随系统会使用 Windows 的深浅色设置。")
                                .muted()
                                .text_sm();

                            ui.row().w_fill().items_center().children(|ui| {
                                save_appearance = ui
                                    .segmented(&mut appearance)
                                    .aria_label("界面主题")
                                    .children(|group| {
                                        group
                                            .item(Appearance::System, "跟随系统")
                                            .icon(IconName::Monitor);
                                        group.item(Appearance::Light, "浅色").icon(IconName::Sun);
                                        group.item(Appearance::Dark, "深色").icon(IconName::Moon);
                                    });
                                ui.spacer();
                            });

                            if !appearance_status.is_empty() {
                                ui.text(&appearance_status)
                                    .text_sm()
                                    .text_color(theme.accent);
                            }

                            ui.separator();

                            save_hide_on_blur = ui
                                .switch(&mut hide_on_blur, "失焦时收起到托盘")
                                .changed();
                            ui.text("切换到其他窗口时自动收起历史窗口，后台继续记录。")
                                .muted()
                                .text_sm();
                            if !self.hide_on_blur_status.is_empty() {
                                ui.text(&self.hide_on_blur_status)
                                    .text_sm()
                                    .text_color(theme.warning);
                            }
                        }
                        SettingsSection::About => {
                            ui.text("关于").text_size(18).font_semibold();
                            ui.row().gap(12).items_center().children(|ui| {
                                ui.image(super::brand::icon()).size(32, 32).alt("应用图标");
                                ui.column().gap(2).children(|ui| {
                                    ui.text("ClipShelf").font_semibold();
                                    ui.text(format_args!(
                                        "剪贴板历史管理器 · 版本 {}",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .muted()
                                    .text_sm();
                                });
                            });

                            ui.separator();

                            ui.text("数据库").font_semibold();
                            ui.text(&storage_path)
                                .text_sm()
                                .selectable()
                                .w_fill()
                                .truncate()
                                .tooltip(&storage_path);
                            ui.text("所有记录只保存在本机，不上传网络。").muted().text_sm();

                            ui.separator();

                            ui.row().w_fill().gap(6).items_center().children(|ui| {
                                ui.text("默认快捷键").font_semibold();
                                ui.spacer();
                                for part in ["Ctrl", "Shift", "V"] {
                                    ui.kbd(part);
                                }
                            });
                        }
                    }
                });
            });
        });

        self.settings_section = section;
        // 加减与输入改的是本帧副本，回写后下一帧才会显示新值；落库仍等「保存」。
        self.capacity = capacity;
        self.appearance = appearance;

        if let Some(path) = remove_excluded_app
            .and_then(|index| self.excluded_apps.get(index))
            .cloned()
        {
            self.set_app_excluded(path, false);
        }
        if pick_excluded_app {
            ui.show_file_dialog(
                "excluded-app",
                FileDialog::open_file()
                    .title("选择要排除的应用")
                    .filter("应用程序", &["exe"]),
            );
        }
        match ui.file_dialog_outcome("excluded-app") {
            Some(FileDialogOutcome::Chosen([path])) => {
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                    && let Some(path) = path.to_str()
                {
                    self.set_app_excluded(path.to_owned(), true);
                } else {
                    self.excluded_apps_status = "请选择有效的 .exe 路径。".into();
                }
            }
            Some(FileDialogOutcome::Unavailable) => {
                self.excluded_apps_status = "系统无法打开文件选择对话框。".into();
            }
            _ => {}
        }

        if pick_folder {
            let mut dialog = FileDialog::open_folder().title("选择数据库保存位置");
            if let Some(parent) = Path::new(&self.storage_path).parent() {
                dialog = dialog.directory(parent);
            }
            ui.show_file_dialog("storage-location", dialog);
        }
        match ui.file_dialog_outcome("storage-location") {
            Some(FileDialogOutcome::Chosen([folder])) => {
                self.relocate_storage(folder.join("history.db"));
            }
            Some(FileDialogOutcome::Unavailable) => {
                self.storage_status = "系统无法打开文件夹选择对话框。".into();
            }
            _ => {}
        }
        if reset_location {
            self.relocate_storage(database::default_db_path());
        }
        self.backup_dialogs(ui, export_backup, choose_restore);

        if save_capacity {
            self.apply_capacity(capacity);
        }
        let pending_retention = ui.local_mut(
            "pending-retention",
            || None,
            |pending| {
                if change_retention && retention_days != 0 {
                    *pending = Some(retention_days);
                }
                *pending
            },
        );
        if change_retention {
            if retention_days == 0 {
                self.apply_retention(0);
            } else {
                ui.open_dialog("retention");
            }
        }
        if let Some(days) = pending_retention {
            let confirmed = ui
                .alert_dialog("retention", "更改保留期限？")
                .description(format_args!(
                    "保存后立即删除最后复制时间超过 {days} 天的历史记录。置顶和收藏将保留。"
                ))
                .confirm("保存并清理")
                .cancel("取消")
                .danger()
                .confirmed();
            if confirmed {
                self.apply_retention(days);
            }
            if confirmed || ui.dialog_dismissed("retention") {
                ui.local_mut(
                    "pending-retention",
                    || None,
                    |pending: &mut Option<i64>| *pending = None,
                );
            }
        }
        if save_appearance {
            self.apply_appearance(appearance, ui);
        }
        if save_hide_on_blur {
            self.apply_hide_on_blur(hide_on_blur);
        }
        ui.local_mut(
            "timed-pause-minutes",
            || self.timed_pause_minutes,
            |minutes| {
                *minutes = timed_pause_minutes;
            },
        );
        if save_timed_pause_minutes {
            self.apply_timed_pause_minutes(timed_pause_minutes);
        }
        if change_timed_pause_enabled {
            self.apply_timed_pause_enabled(timed_pause_enabled);
        }
        if cancel_timed_pause {
            self.cancel_timed_pause();
        }
        if toggle_autostart {
            self.apply_autostart(autostart);
        }
        // 清空历史只在设置页确认；确认后把操作结果留在存储分类里。
        let confirmed = ui
            .alert_dialog("clear", "清空历史？")
            .description("将删除所有非置顶记录，置顶记录会保留。此操作无法撤销。")
            .confirm("清空非置顶")
            .cancel("取消")
            .danger()
            .confirmed();
        if confirmed {
            ui.close_dialog("clear");
            self.perform(Action::Clear, ui);
            self.storage_status = self.status.clone();
        }
        if begin {
            self.begin_capture();
        }
        if cancel {
            self.cancel_capture();
        }
        if reset {
            self.reset_shortcut();
        }
        if leave {
            self.close_settings();
            ui.close_window();
        }
    }

    fn backup_dialogs(&mut self, ui: &mut Ui<'_>, export: bool, restore: bool) {
        if export {
            let filename = format!(
                "ClipShelf-{}.db",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            );
            ui.show_file_dialog(
                "export-backup",
                FileDialog::save_file()
                    .title("导出 ClipShelf 备份")
                    .file_name(filename)
                    .filter("ClipShelf 备份", &["db"]),
            );
        }
        if restore {
            ui.show_file_dialog(
                "choose-backup",
                FileDialog::open_file()
                    .title("选择 ClipShelf 备份")
                    .filter("SQLite 数据库", &["db", "sqlite", "sqlite3"]),
            );
        }

        match ui.file_dialog_outcome("export-backup") {
            Some(FileDialogOutcome::Chosen([path])) => {
                self.storage_status = match self.session.export_backup(path.clone()) {
                    Ok(()) => format!("已导出备份到 {}", path.display()),
                    Err(err) => format!("导出失败：{err}"),
                };
            }
            Some(FileDialogOutcome::Unavailable) => {
                self.storage_status = "系统无法打开保存对话框。".into();
            }
            _ => {}
        }
        match ui.file_dialog_outcome("choose-backup") {
            Some(FileDialogOutcome::Chosen([path])) => {
                match self.session.prepare_restore(path.clone()) {
                    Ok(backup) => {
                        self.prepared_restore = Some(backup);
                        ui.open_dialog("restore-backup");
                    }
                    Err(err) => self.storage_status = format!("无法读取备份：{err}"),
                }
            }
            Some(FileDialogOutcome::Unavailable) => {
                self.storage_status = "系统无法打开文件选择对话框。".into();
            }
            _ => {}
        }
        if let Some(backup) = &self.prepared_restore {
            let filename = backup
                .source
                .file_name()
                .unwrap_or(backup.source.as_os_str());
            let confirmed = ui
                .alert_dialog("restore-backup", "恢复备份？")
                .description(format_args!(
                    "{} 含 {} 条记录。恢复会替换当前历史和应用设置，并先保存恢复前的备份。",
                    filename.to_string_lossy(),
                    backup.records
                ))
                .confirm("替换并恢复")
                .cancel("取消")
                .danger()
                .confirmed();
            if confirmed {
                ui.close_dialog("restore-backup");
                self.restore_backup();
            } else if ui.dialog_dismissed("restore-backup") {
                self.prepared_restore = None;
            }
        }
    }

    /// 设置窗口自绘标题栏：标题、拖动区、最小化与关闭。
    fn settings_header(&mut self, ui: &mut Ui<'_>) -> bool {
        let mut close = false;
        ui.row()
            .w_fill()
            .drag_window()
            .pl(14)
            .pr(8)
            .py(8)
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.text("设置")
                    .text_size(13)
                    .font_semibold()
                    .tooltip("ClipShelf 设置");
                ui.spacer();
                if ui
                    .button("最小化")
                    .icon(IconName::Minus)
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label("最小化")
                    .tooltip("最小化")
                    .clicked()
                {
                    ui.minimize_window();
                }
                if ui
                    .button("关闭")
                    .icon(IconName::Close)
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label("关闭设置")
                    .tooltip("关闭设置（Esc）")
                    .clicked()
                {
                    close = true;
                }
            });
        close
    }
}

fn has_modifier_or_function_key(shortcut: Shortcut) -> bool {
    shortcut.mods.ctrl
        || shortcut.mods.alt
        || shortcut.mods.cmd
        || matches!(
            shortcut.key,
            KeyCode::Named(
                Key::F1
                    | Key::F2
                    | Key::F3
                    | Key::F4
                    | Key::F5
                    | Key::F6
                    | Key::F7
                    | Key::F8
                    | Key::F9
                    | Key::F10
                    | Key::F11
                    | Key::F12
            )
        )
}
