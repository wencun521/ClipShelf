//! 历史窗口：搜索、筛选、列表、详情抽屉与清空确认。

use cpui::{Color, IconName, Key, Ui};

use crate::app::{Action, Filter, HistoryApp};

const ROW_HEIGHT: f32 = 64.0;

impl HistoryApp {
    pub(crate) fn history(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let mut action: Option<Action> = None;
        let mut open_detail: Option<i64> = None;

        self.header(ui);

        let mut query_changed = false;
        ui.row().w_fill().px(14).pb(8).children(|ui| {
            query_changed = ui
                .text_input(&mut self.query)
                .placeholder("搜索剪贴板历史…")
                .icon(IconName::Search)
                .autofocus()
                .clearable()
                .w_fill()
                .changed();
        });
        if query_changed {
            self.selected = 0;
            self.refresh();
        }

        let stats = self.stats;
        let total = self.total;
        let has_more = (self.items.len() as i64) < total;
        let mut filter = self.filter;
        let mut filter_changed = false;
        let mut load_more_clicked = false;
        ui.row()
            .w_fill()
            .px(14)
            .pb(8)
            .gap(8)
            .items_center()
            .children(|ui| {
                filter_changed = ui
                    .segmented(&mut filter)
                    .small()
                    .aria_label("筛选历史")
                    .children(|group| {
                        group
                            .item(Filter::All, "全部")
                            .badge(format_args!("{}", stats.0));
                        group
                            .item(Filter::Pinned, "置顶")
                            .badge(format_args!("{}", stats.1));
                    });
                ui.spacer();
                if has_more && ui.button("加载更多").small().ghost().clicked() {
                    load_more_clicked = true;
                }
                ui.text(format_args!("共 {total} 条")).muted().text_sm();
            });
        if filter_changed {
            self.filter = filter;
            self.selected = 0;
            self.refresh();
        }
        if load_more_clicked {
            self.load_more();
        }

        let mut moved = false;
        let selecting = !self.detail_open && !ui.is_dialog_open("clear");
        if selecting && !self.items.is_empty() {
            let command = ui.input().command;
            let last = self.items.len() - 1;
            if ui.take_key(Key::Down) {
                self.selected = (self.selected + 1).min(last);
                moved = true;
            }
            if ui.take_key(Key::Up) {
                self.selected = self.selected.saturating_sub(1);
                moved = true;
            }
            if ui.take_key(Key::Enter) {
                let id = self.items[self.selected.min(last)].id;
                if command {
                    open_detail = Some(id);
                } else {
                    action = Some(Action::Copy(id));
                }
            }
            if ui.take_key(Key::Escape) {
                ui.hide_window();
            }
        }

        if self.items.is_empty() {
            let (title, description) = if !self.query.trim().is_empty() {
                ("没有匹配的记录", "换个关键词试试，或清空搜索查看全部。")
            } else if self.filter == Filter::Pinned {
                ("还没有置顶记录", "在列表里点置顶，重要内容会固定在最上面。")
            } else {
                ("还没有记录", "复制任意文本，它会自动出现在这里。")
            };
            ui.column()
                .fill()
                .items_center()
                .justify_center()
                .gap(6)
                .children(|ui| {
                    ui.icon(IconName::Clipboard)
                        .size(30)
                        .text_color(theme.muted_foreground);
                    ui.text(title).font_semibold();
                    ui.text(description).muted().text_sm();
                });
        } else {
            // 只在数据变化时生成的行快照；移出再放回，避免闭包借用整个 self。
            let rows = std::mem::take(&mut self.rows);
            let selected = self.selected.min(rows.len() - 1);
            let previous_hover = self.hovered_row;
            let mut hovered_now = None;
            let mut clicked_row = None;

            let response = ui
                .list(rows.len())
                .row_height(ROW_HEIGHT)
                .fill()
                .row_key(|index| rows[index].id)
                .show(|ui, index| {
                    let row = &rows[index];
                    let is_selected = index == selected;
                    let show_actions = is_selected || previous_hover == Some(index);
                    let background = if is_selected {
                        theme.background.mix(theme.accent, 0.10)
                    } else {
                        theme.background
                    };

                    let mut container = ui.row().fill().px(14).gap(12).bg(background);
                    if !is_selected {
                        container = container.hover(|style| style.bg(theme.muted));
                    }

                    let (_, row_response) = container.children_with_response(|ui| {
                        ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                            ui.text(&row.preview).line_clamp(2).w_fill();
                            ui.row().items_center().gap(5).children(|ui| {
                                if row.pinned {
                                    ui.icon(IconName::Pin)
                                        .size(12)
                                        .text_color(theme.accent);
                                }
                                ui.text(&row.meta).muted().text_sm();
                            });
                        });

                        // 固定宽度，悬停时操作出现也不会让预览文字跳动。
                        ui.row().w(118).items_center().gap(1).children(|ui| {
                            if show_actions {
                                if ui
                                    .button("详情")
                                    .icon(IconName::Eye)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .aria_label("详情")
                                    .tooltip("详情")
                                    .clicked()
                                {
                                    open_detail = Some(row.id);
                                }
                                if ui
                                    .button("复制")
                                    .icon(IconName::Copy)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .aria_label("复制")
                                    .tooltip("复制")
                                    .clicked()
                                {
                                    action = Some(Action::Copy(row.id));
                                }
                                if ui
                                    .button("置顶")
                                    .icon(IconName::Pin)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .aria_label(if row.pinned { "取消置顶" } else { "置顶" })
                                    .tooltip(if row.pinned { "取消置顶" } else { "置顶" })
                                    .clicked()
                                {
                                    action = Some(Action::Pin(row.id, !row.pinned));
                                }
                                if ui
                                    .button("删除")
                                    .icon(IconName::Trash)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .aria_label("删除")
                                    .tooltip("删除")
                                    .clicked()
                                {
                                    action = Some(Action::Delete(row.id));
                                }
                            }
                        });
                    });

                    if row_response.hovered() {
                        hovered_now = Some(index);
                    }
                    if row_response.double_clicked() && action.is_none() && open_detail.is_none() {
                        action = Some(Action::Paste(row.id));
                    } else if row_response.clicked() {
                        clicked_row = Some(index);
                    }
                });

            self.hovered_row = hovered_now;
            if let Some(index) = clicked_row {
                self.selected = index;
            }
            if moved {
                ui.scroll_to_row(&response, self.selected.min(rows.len() - 1));
            }
            self.rows = rows;
        }

        self.footer(ui);

        if let Some(id) = open_detail
            && self.open_detail(id)
        {
            ui.open_dialog("detail");
        }

        // 借用详情而不是每帧克隆正文；字符数、行数和相对时间在打开时已算好。
        let mut sheet_action: Option<Action> = None;
        if let Some(item) = self.detail_item.as_ref() {
            let pin_label = if item.is_pinned { "取消置顶" } else { "置顶" };
            let detail_time = self.detail_time.as_str();
            let chars = self.detail_chars;
            let lines = self.detail_lines;
            let _ = ui
                .sheet("detail")
                .title("详情")
                .size(408)
                .children(|ui| {
                    ui.column().h_fill().w_fill().gap(10).children(|ui| {
                        ui.row().gap(6).children(|ui| {
                            ui.badge(format_args!("{} 次复制", item.copy_count));
                            ui.badge(detail_time);
                            ui.badge(format_args!("{chars} 字符 · {lines} 行"));
                        });
                        ui.scroll()
                            .fill()
                            .w_fill()
                            .bordered()
                            .rounded_md()
                            .bg_muted()
                            .p(12)
                            .children(|ui| {
                                ui.text(&item.content)
                                    .text_size(13.0)
                                    .line_height(20.0)
                                    .selectable();
                            });
                        ui.row().w_fill().gap(8).children(|ui| {
                            if ui
                                .button("复制")
                                .icon(IconName::Copy)
                                .primary()
                                .clicked()
                            {
                                sheet_action = Some(Action::Copy(item.id));
                            }
                            if ui.button(pin_label).icon(IconName::Pin).outline().clicked() {
                                sheet_action = Some(Action::Pin(item.id, !item.is_pinned));
                            }
                            ui.spacer();
                            if ui.button("删除").icon(IconName::Trash).ghost().clicked() {
                                sheet_action = Some(Action::Delete(item.id));
                            }
                        });
                    });
                });
        }
        if let Some(sheet_action) = sheet_action {
            ui.close_dialog("detail");
            self.detail_open = false;
            self.perform(sheet_action, ui);
        }
        if ui.dialog_dismissed("detail") {
            self.detail_open = false;
        }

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
        }

        if let Some(action) = action {
            self.perform(action, ui);
        }
    }

    fn header(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let wide = ui.window_size().0 >= 560.0;
        ui.row()
            .w_fill()
            .drag_window()
            .pl(14)
            .pr(8)
            .pt(8)
            .pb(8)
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.row()
                    .w(30)
                    .h(30)
                    .center()
                    .bg(theme.accent)
                    .rounded(8)
                    .children(|ui| {
                        ui.icon(IconName::Clipboard)
                            .size(17)
                            .text_color(Color::hex(0xffffff));
                    });

                ui.text("剪贴板历史").font_semibold();
                if self.paused {
                    ui.text("●").text_color(theme.warning).text_sm();
                    ui.text("已暂停").muted().text_sm();
                } else {
                    ui.text("●").text_color(theme.success).text_sm();
                    ui.text("监听中").muted().text_sm();
                }

                ui.spacer();
                if wide {
                    ui.text(format_args!("{} 呼出", self.shortcut))
                        .muted()
                        .text_sm();
                }

                if ui
                    .button(if self.paused { "恢复记录" } else { "暂停记录" })
                    .icon(if self.paused {
                        IconName::Play
                    } else {
                        IconName::Pause
                    })
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label(if self.paused { "恢复记录" } else { "暂停记录" })
                    .tooltip(if self.paused { "恢复记录" } else { "暂停记录" })
                    .clicked()
                {
                    self.toggle_pause();
                }
                if ui
                    .button("清空历史")
                    .icon(IconName::Trash)
                    .icon_only()
                    .small()
                    .ghost()
                    .disabled(self.items.is_empty())
                    .aria_label("清空历史")
                    .tooltip("清空历史")
                    .clicked()
                {
                    ui.open_dialog("clear");
                }
                if ui
                    .button("最小化")
                    .icon(IconName::Minus)
                    .icon_only()
                    .ghost()
                    .aria_label("最小化")
                    .tooltip("最小化")
                    .clicked()
                {
                    ui.minimize_window();
                }
                let maximized = ui.window_maximized();
                let (label, icon) = if maximized {
                    ("还原", IconName::WindowRestore)
                } else {
                    ("最大化", IconName::WindowMaximize)
                };
                if ui
                    .button(label)
                    .icon(icon)
                    .icon_only()
                    .ghost()
                    .aria_label(label)
                    .tooltip(label)
                    .maximize_button()
                    .clicked()
                {
                    ui.set_window_maximized(!maximized);
                }
                if ui
                    .button("关闭到托盘")
                    .icon(IconName::Close)
                    .icon_only()
                    .ghost()
                    .aria_label("关闭到托盘")
                    .tooltip("关闭到托盘")
                    .clicked()
                {
                    self.hide_to_tray();
                }
            });
    }

    fn footer(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        ui.separator();
        ui.row()
            .w_fill()
            .px(14)
            .py(9)
            .gap(8)
            .items_center()
            .children(|ui| {
                let dot = if self.paused {
                    theme.warning
                } else {
                    theme.success
                };
                ui.text("●").text_color(dot).text_sm();
                ui.text(&self.status)
                    .muted()
                    .text_sm()
                    .w(150)
                    .truncate();
                ui.spacer();

                ui.kbd("↑");
                ui.kbd("↓");
                ui.text("选择").muted().text_sm();
                ui.text("·").muted().text_sm();
                ui.kbd("Enter");
                ui.text("复制").muted().text_sm();
                ui.text("·").muted().text_sm();
                ui.kbd("Ctrl");
                ui.kbd("Enter");
                ui.text("详情").muted().text_sm();
            });
    }
}
