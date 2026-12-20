//! 托盘右键菜单：CPUI 绘制的紧凑菜单窗口。

use cpui::{IconName, Key, Ui};

use crate::app::HistoryApp;

/// 托盘菜单里选中的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Open,
    TogglePause,
    TimedPause,
    Settings,
    Quit,
}

impl HistoryApp {
    pub(crate) fn tray_menu(&mut self, ui: &mut Ui<'_>) {
        if ui.take_key(Key::Escape) {
            ui.close_window();
            return;
        }
        // 菜单打开后获得焦点；失去焦点（点了别处）就收起。
        if ui.window_focused() {
            self.tray_menu_focused = true;
        } else if self.tray_menu_focused {
            ui.close_window();
            return;
        }

        let theme = ui.theme();
        let mut action = None;
        ui.column()
            .fill()
            .w_fill()
            .p(4)
            .rounded_md()
            .bordered()
            .bg(theme.background)
            .children(|ui| {
                if ui
                    .menu_item("打开历史")
                    .icon(IconName::Clipboard)
                    .shortcut(self.shortcut)
                    .clicked()
                {
                    action = Some(Action::Open);
                }
                if ui
                    .menu_item(if self.paused {
                        "恢复记录"
                    } else {
                        "暂停记录"
                    })
                    .icon(if self.paused {
                        IconName::Play
                    } else {
                        IconName::Pause
                    })
                    .checked(self.paused)
                    .clicked()
                {
                    action = Some(Action::TogglePause);
                }
                if self.timed_pause_enabled
                    && ui
                        .menu_item(format_args!("暂停 {} 分钟", self.timed_pause_minutes))
                        .icon(IconName::Pause)
                        .clicked()
                {
                    action = Some(Action::TimedPause);
                }
                if ui.menu_item("设置…").icon(IconName::Settings).clicked() {
                    action = Some(Action::Settings);
                }
                ui.menu_separator();
                if ui.menu_item("退出").icon(IconName::Power).clicked() {
                    action = Some(Action::Quit);
                }
            });

        if let Some(action) = action {
            ui.close_window();
            match action {
                Action::Open => self.show_main_pending = true,
                Action::TogglePause => self.toggle_pause(),
                Action::TimedPause => self.pause_for(ui.waker()),
                Action::Settings => self.request_settings(ui),
                Action::Quit => self.quit_pending = true,
            }
        }
    }
}
