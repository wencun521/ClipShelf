//! 历史窗口：搜索、列表、键盘操作与清空确认。

use cpui::{Align, Key, Ui};

use crate::app::{Action, HistoryApp};
use crate::session::fmt_time;

/// 列表行的展示快照，避免在列表闭包里借用整个应用状态。
struct Row {
    id: i64,
    preview: String,
    meta: String,
    pinned: bool,
}

impl HistoryApp {
    pub(crate) fn history(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let stripe = theme.background.mix(theme.foreground, 0.035);
        let shortcut = self.shortcut;
        let mut action: Option<Action> = None;

        ui.row().w_fill().px(14).py(10).gap(10).children(|ui| {
            ui.heading("剪贴板历史");
            if self.paused {
                ui.text("已暂停").muted().text_sm();
            }
            ui.spacer();
            if ui.button("清空").small().ghost().clicked() {
                self.confirm_clear = true;
            }
            if ui
                .button(if self.paused { "恢复记录" } else { "暂停记录" })
                .small()
                .ghost()
                .clicked()
            {
                self.toggle_pause();
            }
        });

        ui.row().w_fill().px(14).pb(6).children(|ui| {
            let changed = ui
                .text_input(&mut self.query)
                .placeholder("搜索历史…")
                .autofocus()
                .clearable()
                .w_fill()
                .changed();
            if changed {
                self.refresh();
            }
        });

        ui.row().w_fill().px(14).py(4).gap(8).children(|ui| {
            ui.text(format!("{} 条", self.items.len()))
                .muted()
                .text_sm();
            ui.spacer();
            ui.text(&self.status).muted().text_sm();
        });

        if self.confirm_clear {
            ui.row().w_fill().px(14).py(8).gap(10).bg_muted().children(|ui| {
                ui.text("清空所有非置顶记录？").text_sm();
                ui.spacer();
                if ui.button("清空").small().danger().clicked() {
                    action = Some(Action::Clear);
                    self.confirm_clear = false;
                }
                if ui.button("取消").small().ghost().clicked() {
                    self.confirm_clear = false;
                }
            });
        }

        let rows: Vec<Row> = self
            .items
            .iter()
            .map(|item| Row {
                id: item.id,
                preview: item.preview(160),
                meta: format!("{}× · {}", item.copy_count, fmt_time(item.last_copied_at)),
                pinned: item.is_pinned,
            })
            .collect();

        let mut moved = false;
        if !rows.is_empty() {
            let last = rows.len() - 1;
            if ui.take_key(Key::Down) {
                self.selected = (self.selected + 1).min(last);
                moved = true;
            }
            if ui.take_key(Key::Up) {
                self.selected = self.selected.saturating_sub(1);
                moved = true;
            }
            if ui.take_key(Key::Enter) {
                if let Some(row) = rows.get(self.selected) {
                    action = Some(Action::Copy(row.id));
                }
            }
        }
        if ui.take_key(Key::Escape) {
            ui.hide_window();
        }

        if rows.is_empty() {
            let message = if self.query.trim().is_empty() {
                "还没有记录，复制一段文本试试"
            } else {
                "没有匹配的记录"
            };
            ui.column().fill().px(14).py(24).children(|ui| {
                ui.text(message).muted();
            });
        } else {
            let selected = self.selected.min(rows.len() - 1);
            let response = ui.list(rows.len()).row_height(48).fill().show(|ui, index| {
                let row = &rows[index];
                let background = if index == selected {
                    theme.background.mix(theme.accent, 0.18)
                } else if index % 2 == 1 {
                    stripe
                } else {
                    theme.background
                };
                ui.row().fill().px(14).gap(10).bg(background).children(|ui| {
                    ui.column().gap(2).w_fill().children(|ui| {
                        ui.text(&row.preview).truncate();
                        ui.text(&row.meta).muted().text_sm();
                    });
                    if row.pinned {
                        ui.text("📌").text_sm();
                    }
                    if ui.button("复制").small().outline().clicked() {
                        action = Some(Action::Copy(row.id));
                    }
                    if ui
                        .button(if row.pinned { "取消置顶" } else { "置顶" })
                        .small()
                        .ghost()
                        .clicked()
                    {
                        action = Some(Action::Pin(row.id, !row.pinned));
                    }
                    if ui.button("删除").small().ghost().danger().clicked() {
                        action = Some(Action::Delete(row.id));
                    }
                });
            });
            if moved {
                ui.scroll_to_row(&response, self.selected.min(rows.len() - 1));
            }
        }

        ui.row().w_fill().px(14).pt(2).pb(10).gap(12).children(|ui| {
            let hint = format!("{} 呼出 · ↑↓ 选择 · Enter 复制 · Esc 隐藏", shortcut);
            ui.text(hint).muted().text_sm().text_align(Align::Start);
        });

        if let Some(action) = action {
            let copying = matches!(&action, Action::Copy(_));
            self.perform(action);
            if copying {
                ui.hide_window();
            }
        }
    }
}
