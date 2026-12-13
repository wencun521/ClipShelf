//! 设置页：左侧分类导航，右侧设置区。

use cpui::{Appearance, IconName, Key, KeyCode, Shortcut, Ui};

use crate::app::{CAPACITY_MAX, CAPACITY_MIN, HistoryApp, SettingsSection};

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
        } else if ui.take_key(Key::Escape) {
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
        let mut autostart = self.autostart;
        let autostart_status = self.autostart_status.clone();
        let mut appearance = self.appearance;
        let appearance_status = self.appearance_status.clone();
        let stats = self.stats;
        let (mut begin, mut cancel, mut reset) = (false, false, false);
        let (mut save_capacity, mut toggle_autostart) = (false, false);
        let mut save_appearance = false;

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
                        ui.sidebar_item(&mut section, SettingsSection::Capacity, "容量")
                            .icon(IconName::Database);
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

            ui.column().fill().px(22).py(18).children(|ui| {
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
                        }
                        SettingsSection::Capacity => {
                            ui.text("容量").text_size(18).font_semibold();
                            ui.text("超过上限时优先清理最旧的非置顶记录，置顶记录不参与清理。")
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
                                ui.text(format_args!("{} 条 · 置顶 {}", stats.0, stats.1))
                                    .muted()
                                    .text_sm();
                            });
                            ui.text("默认 1,000 条。保存后立即按新上限清理，操作不可撤销。")
                                .muted()
                                .text_sm();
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

                            ui.text("主题只影响本机界面外观，不改变记录内容，也不需要网络。")
                                .muted()
                                .text_sm();
                        }
                        SettingsSection::About => {
                            ui.text("关于").text_size(18).font_semibold();
                            ui.row().gap(12).items_center().children(|ui| {
                                ui.image(super::brand::icon()).size(32, 32).alt("应用图标");
                                ui.column().gap(2).children(|ui| {
                                    ui.text("剪贴板历史").font_semibold();
                                    ui.text(format_args!("版本 {}", env!("CARGO_PKG_VERSION")))
                                        .muted()
                                        .text_sm();
                                });
                            });

                            ui.separator();

                            ui.text("数据库").font_semibold();
                            let path = crate::infrastructure::database::db_path()
                                .display()
                                .to_string();
                            ui.text(&path)
                                .text_sm()
                                .selectable()
                                .w_fill()
                                .truncate()
                                .tooltip(&path);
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
        if save_capacity {
            self.apply_capacity(capacity);
        }
        if save_appearance {
            self.apply_appearance(appearance, ui);
        }
        if toggle_autostart {
            self.apply_autostart(autostart);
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
        }
    }

    fn settings_header(&mut self, ui: &mut Ui<'_>) -> bool {
        let mut back = false;
        ui.row()
            .w_fill()
            .drag_window()
            .pl(8)
            .pr(8)
            .py(8)
            .gap(6)
            .items_center()
            .children(|ui| {
                if ui
                    .button("返回")
                    .icon(IconName::ArrowLeft)
                    .small()
                    .ghost()
                    .aria_label("返回历史")
                    .tooltip("返回历史（Esc）")
                    .clicked()
                {
                    back = true;
                }
                ui.text("设置")
                    .text_size(15)
                    .font_semibold()
                    .tooltip("剪贴板历史设置");
                ui.spacer();
                self.window_controls(ui);
            });
        back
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
