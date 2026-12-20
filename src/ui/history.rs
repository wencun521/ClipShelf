//! 历史窗口：搜索、筛选、列表、详情抽屉与清空确认。

use std::path::Path;
use std::time::Duration;

use cpui::{Color, IconName, Key, Ui};

use crate::app::{Action, Filter, HistoryApp, RowView};
use crate::domain::ItemKind;
use crate::infrastructure::database::Stats;
use crate::infrastructure::windows::paste::{self, ShortcutState};
use crate::infrastructure::windows::shell_icon;
use crate::ui::item_menu::{self, MenuChoice, MenuTarget};

const ESTIMATED_ROW_HEIGHT: f32 = 72.0;

fn filter_bar(ui: &mut Ui<'_>, filter: &mut Filter, stats: Stats) {
    let filters = [
        (Filter::All, "全部", IconName::Layers, stats.total),
        (Filter::Images, "图片", IconName::Image, stats.images),
        (Filter::Files, "文件", IconName::Files, stats.files),
        (Filter::Favorites, "收藏", IconName::Star, stats.favorites),
        (Filter::Pinned, "置顶", IconName::Pin, stats.pinned),
    ];
    let compact = ui.window_size().0 < 600.0;
    let mut theme = ui.theme();
    theme.foreground = theme.accent;
    theme.spacing = 4.0;
    ui.with_theme(theme, |ui| {
        ui.segmented(filter)
            .w_fill()
            .aria_label("筛选历史")
            .children(|group| {
                for (kind, label, icon, count) in filters {
                    let item = group
                        .item(kind, label)
                        .icon(icon)
                        .icon_only()
                        .tooltip(format_args!("{label} · {count} 条"));
                    if compact && count > 999 {
                        item.badge("999+");
                    } else {
                        item.badge(count);
                    }
                }
            });
    });
}

fn row_heading_icon(ui: &mut Ui<'_>, row: &RowView) {
    let source = row.source_exe.as_deref().map(Path::new);
    let app_name = source
        .and_then(Path::file_stem)
        .and_then(|name| name.to_str());
    let bitmap = source.and_then(shell_icon::for_path);
    let theme = ui.theme();
    let (_, response) = ui.row().w(18).h(18).center().children_with_response(|ui| {
        if let Some(bitmap) = &bitmap {
            ui.image(bitmap)
                .size(16, 16)
                .alt(app_name.unwrap_or("来源应用"));
        } else {
            let (icon, swatch) = row.icon;
            let color = match icon {
                IconName::Link | IconName::Mail => theme.accent,
                IconName::Folder => theme.warning,
                IconName::Terminal | IconName::Code => theme.success,
                _ => swatch.unwrap_or(theme.muted_foreground),
            };
            ui.icon(icon).size(16).text_color(color);
        }
    });
    if let Some(app_name) = app_name {
        ui.tooltip(&response, format_args!("来源应用 · {app_name}"));
    }
}

fn row_preview(ui: &mut Ui<'_>, row: &RowView) {
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        if let Some(bitmap) = &row.thumbnail {
            let (width, height) = bitmap.size();
            let scale = (96.0 / width.max(1) as f32).min(45.0 / height.max(1) as f32);
            ui.image(bitmap)
                .size(width as f32 * scale, height as f32 * scale)
                .alt("图片缩略图");
            if row.kind == ItemKind::Image {
                return;
            }
        } else if row.kind == ItemKind::Files {
            if let Some(icon) = row.file_icon() {
                ui.image(&icon).size(16, 16).alt("文件图标");
            } else {
                let color = ui.theme().muted_foreground;
                ui.icon(row.icon.0).size(16).text_color(color);
            }
        }

        // 预览按剩余宽度折行，长网址也不会撑开剪切项。
        ui.row().w_fill().overflow_hidden().children(|ui| {
            ui.text(&row.preview)
                .text_size(12)
                .line_height(15)
                .font_semibold()
                .w(cpui::Sizing::Percent(1.0))
                .line_clamp(3)
                .tooltip(&row.preview);
        });
    });
}

fn row_actions(ui: &mut Ui<'_>, row: &RowView) -> Option<MenuChoice> {
    use MenuChoice::{Action as Run, Detail};
    let id = row.id;
    let mut choice = None;
    for (label, icon, active, next) in [
        ("详情", IconName::Eye, false, Detail(id)),
        ("复制", IconName::Copy, false, Run(Action::Copy(id))),
        (
            if row.favorite {
                "取消收藏"
            } else {
                "收藏"
            },
            IconName::Star,
            row.favorite,
            Run(Action::Favorite(id, !row.favorite)),
        ),
        (
            if row.pinned { "取消置顶" } else { "置顶" },
            IconName::Pin,
            row.pinned,
            Run(Action::Pin(id, !row.pinned)),
        ),
        ("删除", IconName::Trash, false, Run(Action::Delete(id))),
    ] {
        let button = ui
            .button(label)
            .icon(icon)
            .icon_only()
            .small()
            .aria_label(label)
            .tooltip(label);
        let button = if active {
            button.primary()
        } else {
            button.ghost()
        };
        if button.clicked() {
            choice = Some(next);
        }
    }
    choice
}

impl HistoryApp {
    pub(crate) fn history(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let mut action: Option<Action> = None;
        let mut open_detail: Option<i64> = None;
        let mut edit_note: Option<i64> = None;

        self.header(ui);

        let mut query_changed = false;
        ui.row().w_fill().px(12).pt(2).pb(7).children(|ui| {
            ui.row()
                .w_fill()
                .h(36)
                .items_center()
                .px(7)
                .rounded(9)
                .bg(theme.muted)
                .focus_within(|style| style.bg(theme.muted.mix(theme.accent, 0.05)))
                .children(|ui| {
                    let search = ui
                        .text_input(&mut self.query)
                        .unframed()
                        .placeholder("搜索内容或备注…")
                        .icon(IconName::Search)
                        .autofocus()
                        .clearable()
                        .w_fill()
                        .response();
                    if self.focus_search_pending
                        && ui.window_focused()
                        && !self.privacy_pending
                        && !self.detail_open
                        && self.note_editor.is_none()
                    {
                        ui.focus(&search);
                        self.focus_search_pending = false;
                    }
                    query_changed = search.changed();
                });
        });
        if query_changed {
            self.selected = 0;
            self.refresh();
        }

        let narrow = ui.window_size().0 < 460.0;
        let stats = self.stats;
        let total = self.total;
        let has_more = (self.items.len() as i64) < total;
        let mut filter = self.filter;
        let mut load_more_clicked = false;
        let show_total = !self.query.trim().is_empty();
        let separate_page_row = narrow || (show_total && has_more && ui.window_size().0 < 540.0);
        let mut pagination = |ui: &mut Ui<'_>| {
            if separate_page_row || show_total {
                ui.text(format_args!("共 {total} 条")).muted().text_sm();
            }
            if separate_page_row {
                ui.spacer();
            }
            if has_more && ui.button("加载更多").small().ghost().clicked() {
                load_more_clicked = true;
            }
        };
        ui.row()
            .w_fill()
            .px(12)
            .pb(6)
            .gap(8)
            .items_center()
            .children(|ui| {
                filter_bar(ui, &mut filter, stats);
                if !separate_page_row {
                    pagination(ui);
                }
            });
        if separate_page_row && (has_more || show_total) {
            ui.row().w_fill().px(14).items_center().children(pagination);
        }
        if filter != self.filter {
            self.filter = filter;
            self.selected = 0;
            self.refresh();
        }
        if load_more_clicked {
            self.load_more();
        }

        let mut moved = false;
        // 隐私提示是模态弹层：打开时不能抢走它的 Esc，也不能让方向键和 Enter 落到列表。
        // 右键菜单打开时，方向键和 Enter 属于菜单，列表不再处理。
        let selecting = !self.detail_open
            && self.note_editor.is_none()
            && !self.privacy_pending
            && !ui.is_dialog_open("privacy")
            && self.menu_row_id.is_none();
        let escape = selecting && ui.take_key(Key::Escape);
        if escape {
            ui.hide_window();
        }
        if selecting && !escape && !self.items.is_empty() {
            let command = ui.input().command;
            let shift = ui.input().shift;
            let last = self.items.len() - 1;
            if ui.take_key(Key::Down) {
                self.selected = (self.selected + 1).min(last);
                moved = true;
            }
            if ui.take_key(Key::Up) {
                self.selected = self.selected.saturating_sub(1);
                moved = true;
            }
            if ui.take_key(Key::Enter) && self.keyboard_paste.is_none() {
                let id = self.items[self.selected.min(last)].id;
                if command {
                    open_detail = Some(id);
                } else if shift {
                    self.keyboard_paste = Some(id);
                } else {
                    action = Some(Action::Copy(id));
                }
            }
            if let Some(id) = self.keyboard_paste {
                match paste::keyboard_shortcut_state() {
                    ShortcutState::Held => ui.request_repaint_after(Duration::from_millis(25)),
                    ShortcutState::Released => {
                        self.keyboard_paste = None;
                        action = Some(Action::Paste(id));
                    }
                    ShortcutState::FocusLost => self.keyboard_paste = None,
                }
            }
        } else {
            self.keyboard_paste = None;
        }

        if self.items.is_empty() {
            self.hovered_row = None;
            self.menu_row_id = None;
            let (title, description) = if !self.query.trim().is_empty() {
                ("没有匹配的记录", "换个关键词试试，或清空搜索查看全部。")
            } else if self.filter == Filter::Images {
                ("还没有图片", "复制一张图片，它会自动出现在这里。")
            } else if self.filter == Filter::Files {
                ("还没有文件记录", "在资源管理器里复制文件或文件夹试试。")
            } else if self.filter == Filter::Favorites {
                ("还没有收藏", "在列表里点星标，常用内容会集中到这里。")
            } else if self.filter == Filter::Pinned {
                ("还没有置顶记录", "在列表里点置顶，重要内容会固定在最上面。")
            } else {
                ("还没有记录", "复制文本、图片或文件，它会自动出现在这里。")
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
            let mut context_row = None;

            let response = ui
                .list(rows.len())
                .estimated_row_height(ESTIMATED_ROW_HEIGHT)
                .fill()
                .row_key(|index| rows[index].id)
                .show(|ui, index| {
                    let row = &rows[index];
                    let is_selected = index == selected;
                    let show_actions = previous_hover == Some(row.id);
                    let background = if is_selected {
                        theme.background.mix(theme.accent, 0.10)
                    } else {
                        theme.background
                    };

                    ui.row().w_fill().px(6).py(2).children(|ui| {
                        let mut container = ui
                            .row()
                            .w_fill()
                            .rounded(9)
                            .items_center()
                            .pr(8)
                            .gap(9)
                            .bg(background);
                        if !is_selected {
                            container = container.hover(|style| style.bg(theme.muted));
                        }

                        let (_, row_response) = container.children_with_response(|ui| {
                            let stripe = if is_selected {
                                theme.accent
                            } else {
                                Color::hex(0).alpha(0.0)
                            };
                            ui.column()
                                .w(3)
                                .h(44)
                                .rounded(2)
                                .bg(stripe)
                                .children(|_| {});
                            ui.column().w_fill().py(6).gap(3).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .h(theme.control_height_sm)
                                    .items_center()
                                    .gap(4)
                                    .children(|ui| {
                                        row_heading_icon(ui, row);
                                        ui.text(row.type_label).muted().text_size(12);
                                        ui.spacer();
                                        if row.pinned {
                                            ui.icon(IconName::Pin)
                                                .size(12)
                                                .text_color(theme.accent)
                                                .aria_label("置顶");
                                        }
                                        if row.favorite {
                                            ui.icon(IconName::Star)
                                                .size(12)
                                                .text_color(theme.accent)
                                                .aria_label("收藏");
                                        }
                                        if show_actions {
                                            match row_actions(ui, row) {
                                                Some(MenuChoice::Action(next)) => {
                                                    action = Some(next)
                                                }
                                                Some(MenuChoice::Detail(id)) => {
                                                    open_detail = Some(id)
                                                }
                                                Some(MenuChoice::EditNote(id)) => {
                                                    edit_note = Some(id)
                                                }
                                                None => {}
                                            }
                                        } else {
                                            ui.text(&row.time)
                                                .muted()
                                                .text_size(11)
                                                .tabular_nums(true)
                                                .truncate();
                                        }
                                    });
                                if let Some(name) = &row.phrase_name {
                                    ui.text(name)
                                        .w_fill()
                                        .text_size(13)
                                        .font_semibold()
                                        .text_color(theme.accent)
                                        .truncate()
                                        .tooltip(name);
                                }
                                row_preview(ui, row);
                            });
                        });

                        if row_response.hovered() {
                            hovered_now = Some(row.id);
                            // 菜单在列表层级声明，避免被虚拟列表裁剪；这里只记录命中的行。
                            if ui.input().secondary {
                                clicked_row = Some(index);
                                context_row = Some(row.id);
                            }
                        }
                        if row_response.double_clicked()
                            && action.is_none()
                            && open_detail.is_none()
                        {
                            action = Some(Action::Paste(row.id));
                        } else if row_response.clicked() {
                            clicked_row = Some(index);
                        }
                    });
                });

            // 行内控件在取得悬停响应之前已绘制，切换时补一帧，鼠标停住也能及时更新。
            if previous_hover != hovered_now {
                self.hovered_row = hovered_now;
                ui.request_repaint();
            }
            if let Some(index) = clicked_row {
                self.selected = index;
            }
            if moved {
                ui.scroll_to_row(&response, self.selected.min(rows.len() - 1));
            }
            if let Some(id) = context_row {
                self.menu_row_id = Some(id);
            }
            self.rows = rows;

            if let Some(id) = self.menu_row_id {
                let target = self
                    .rows
                    .iter()
                    .find(|row| row.id == id)
                    .map(|row| MenuTarget {
                        id: row.id,
                        kind: row.kind,
                        can_preview: row.can_preview,
                        pinned: row.pinned,
                        favorite: row.favorite,
                        has_note: row.phrase_name.is_some(),
                        has_source: row.source_exe.is_some(),
                    });
                if let Some(target) = target {
                    match ui
                        .context_menu(&response)
                        .children(|ui| item_menu::items(ui, target))
                    {
                        Some(Some(choice)) => {
                            self.menu_row_id = None;
                            match choice {
                                MenuChoice::Action(next) => action = Some(next),
                                MenuChoice::Detail(id) => open_detail = Some(id),
                                MenuChoice::EditNote(id) => edit_note = Some(id),
                            }
                        }
                        Some(None) => {}
                        // 点击外部、Esc 或列表刷新后菜单已关闭。
                        None => self.menu_row_id = None,
                    }
                } else {
                    self.menu_row_id = None;
                }
            }
        }

        self.footer(ui);

        if let Some(id) = open_detail
            && self.open_detail(id)
        {
            ui.open_dialog("detail");
        }

        if let Some(id) = edit_note
            && self.open_note_editor(id)
        {
            ui.open_dialog("note");
        }

        // 备注关闭后的首帧，CPUI 的 Esc 目标可能仍指向上一帧的备注弹窗。
        // 主窗口知道实际还开着哪个弹层，直接让 Esc 关闭当前最上层。
        if (self.note_editor.is_some() || self.detail_open) && ui.take_key(Key::Escape) {
            if self.note_editor.is_some() {
                ui.close_dialog("note");
                self.note_editor = None;
            } else {
                ui.close_dialog("detail");
                self.dismiss_detail();
            }
        }
        self.detail_sheet(ui);
        self.note_dialog(ui);

        // 首次启动的隐私提示：确认或关闭后写入标记，之后不再出现。
        if self.privacy_pending {
            let ack = ui.dialog("privacy").title("开始使用前").children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.text("本机会完整保存你复制的文本，包括密码、验证码和令牌。")
                        .font_semibold();
                    ui.text("数据库未加密，只存在这台电脑上，既不上传也不写入日志。")
                        .muted()
                        .text_sm();
                    ui.text("识别到的来源应用路径也会保存在本机数据库中。")
                        .muted()
                        .text_sm();
                    ui.text("复制敏感内容前，先用托盘菜单或标题栏的暂停按钮停止记录；随时可以删除单条或清空历史。")
                        .muted()
                        .text_sm();
                    ui.row().w_fill().children(|ui| {
                        ui.spacer();
                        ui.button("我知道了").primary().clicked()
                    })
                })
            });
            match ack {
                Some(true) => {
                    ui.close_dialog("privacy");
                    self.acknowledge_privacy();
                }
                Some(false) => {}
                None => ui.open_dialog("privacy"),
            }
            if self.privacy_pending && ui.dialog_dismissed("privacy") {
                self.acknowledge_privacy();
            }
        }

        if let Some(action) = action {
            self.perform(action, ui);
        }
    }

    fn detail_sheet(&mut self, ui: &mut Ui<'_>) {
        let Some(item) = self.detail_item.as_ref() else {
            return;
        };
        let title = match item.kind {
            ItemKind::Text => "原文",
            ItemKind::Image => "图片预览",
            ItemKind::Files => "文件路径",
        };
        let id = item.id;
        let (primary_label, primary_icon, primary_action) = match item.kind {
            ItemKind::Text => ("复制", IconName::Copy, Action::Copy(id)),
            ItemKind::Image => ("另存为…", IconName::Save, Action::SaveImage(id)),
            ItemKind::Files => ("打开位置", IconName::FolderOpen, Action::RevealFiles(id)),
        };
        let secondary_action = match item.kind {
            ItemKind::Text => None,
            ItemKind::Image => Some(("复制图片", Action::Copy(id))),
            ItemKind::Files => Some(("复制路径", Action::CopyPath(id))),
        };
        let width = (ui.window_size().0 - 16.0).min(408.0);
        let mut edit_note = false;
        let result = ui.sheet("detail").title(title).size(width).children(|ui| {
            ui.column().h_fill().w_fill().gap(12).children(|ui| {
                if let Some(note) = item.phrase_name.as_deref() {
                    ui.row()
                        .w_fill()
                        .gap(8)
                        .p(8)
                        .rounded_md()
                        .bg_muted()
                        .items_center()
                        .children(|ui| {
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.text("备注").muted().text_sm();
                                ui.text(note)
                                    .w_fill()
                                    .font_semibold()
                                    .truncate()
                                    .tooltip(note);
                            });
                            edit_note = ui
                                .button("编辑备注")
                                .icon(IconName::Edit)
                                .icon_only()
                                .ghost()
                                .tooltip("编辑备注")
                                .clicked();
                        });
                } else {
                    edit_note = ui.button("添加备注").icon(IconName::Edit).ghost().clicked();
                }
                ui.scroll().fill().w_fill().children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        if let Some(bitmap) = &self.detail_bitmap {
                            let (image_width, image_height) = bitmap.size();
                            let max_height = if item.kind == ItemKind::Image {
                                460.0
                            } else {
                                240.0
                            };
                            let scale = (ui.available_width() / image_width as f32)
                                .min(max_height / image_height as f32)
                                .min(1.0);
                            ui.row().w_fill().center().children(|ui| {
                                ui.image(bitmap)
                                    .size(image_width as f32 * scale, image_height as f32 * scale)
                                    .alt("图片预览");
                            });
                        }
                        if item.kind == ItemKind::Image {
                            if self.detail_bitmap.is_some() {
                                ui.text(format_args!(
                                    "{} × {}",
                                    item.image_width, item.image_height
                                ))
                                .muted()
                                .text_sm();
                            } else {
                                ui.text("图片数据不可用，请重新复制。").muted();
                            }
                        } else {
                            ui.text(&item.content)
                                .w_fill()
                                .text_size(14.0)
                                .line_height(22.0)
                                .selectable();
                        }
                    });
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    let close = ui.button("关闭").ghost().clicked();
                    ui.spacer();
                    let mut action = None;
                    if let Some((label, next)) = secondary_action
                        && ui.button(label).outline().clicked()
                    {
                        action = Some(next);
                    }
                    let primary = ui.button(primary_label).icon(primary_icon).primary();
                    let primary = if item.kind == ItemKind::Image {
                        primary.disabled(self.detail_bitmap.is_none())
                    } else {
                        primary
                    };
                    if primary.clicked() {
                        action = Some(primary_action);
                    }
                    (close, action)
                })
            })
        });
        if ui.dialog_dismissed("detail") || matches!(result, Some((true, _))) {
            ui.close_dialog("detail");
            self.dismiss_detail();
        } else if let Some((false, Some(action))) = result {
            if matches!(action, Action::Copy(_) | Action::CopyPath(_)) {
                ui.close_dialog("detail");
                self.dismiss_detail();
            }
            self.perform(action, ui);
        } else if edit_note && self.open_note_editor(id) {
            ui.open_dialog("note");
        }
    }

    fn note_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(editor) = self.note_editor.as_mut() else {
            return;
        };
        let title = if editor.original.is_empty() {
            "添加备注"
        } else {
            "编辑备注"
        };
        let result = ui.dialog("note").title(title).children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                let input = ui
                    .text_input(&mut editor.draft)
                    .placeholder("例如：收货地址")
                    .aria_label("备注")
                    .autofocus()
                    .w_fill()
                    .response();
                if input.changed() {
                    editor.error = None;
                }
                if let Some(error) = &editor.error {
                    ui.text(error).text_sm();
                }
                let unchanged = editor.draft.trim() == editor.original;
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.spacer();
                    let cancel = ui.button("取消").ghost().clicked();
                    let save = ui.button("保存").primary().disabled(unchanged).clicked();
                    (cancel, save || (!unchanged && input.submitted()))
                })
            })
        });

        if ui.dialog_dismissed("note") || matches!(result, Some((true, _))) {
            ui.close_dialog("note");
            self.note_editor = None;
        } else if matches!(result, Some((false, true))) {
            match self.session.set_phrase_name(editor.id, &editor.draft) {
                Ok(()) => {
                    let name = editor.draft.trim();
                    if let Some(detail) = self.detail_item.as_mut()
                        && detail.id == editor.id
                    {
                        detail.phrase_name = (!name.is_empty()).then(|| name.to_owned());
                    }
                    self.status = if name.is_empty() {
                        "已移除备注"
                    } else {
                        "已保存备注"
                    }
                    .into();
                    ui.close_dialog("note");
                    self.note_editor = None;
                    self.refresh();
                }
                Err(err) => editor.error = Some(format!("保存失败：{err}")),
            }
        }
    }

    fn header(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let narrow = ui.window_size().0 < 400.0;
        ui.row()
            .w_fill()
            .drag_window()
            .px(13)
            .h(42)
            .gap(5)
            .items_center()
            .children(|ui| {
                ui.image(super::brand::icon()).size(25, 25).alt("ClipShelf");
                ui.text("ClipShelf")
                    .text_size(15)
                    .font_semibold()
                    .tooltip(format_args!("{} 呼出", self.shortcut));
                // 用一个小圆形容器代替「●」文本，避免读屏把装饰字符念出来。
                let (dot, label) = if self.paused {
                    (theme.warning, "已暂停")
                } else {
                    (theme.success, "监听中")
                };
                ui.column().w(7).h(7).rounded(4).bg(dot).children(|_| {});
                if !narrow {
                    ui.text(label).muted().text_sm();
                }

                ui.spacer();

                let on_top = self.always_on_top;
                let fixed = ui
                    .button(if on_top {
                        "取消固定窗口"
                    } else {
                        "固定窗口在最前"
                    })
                    .icon(IconName::Pin)
                    .icon_only()
                    .small();
                let fixed = if on_top {
                    fixed.primary()
                } else {
                    fixed.ghost()
                };
                if fixed
                    .aria_label(if on_top {
                        "取消固定窗口"
                    } else {
                        "固定窗口在最前"
                    })
                    .tooltip(if on_top {
                        "取消固定窗口"
                    } else {
                        "固定窗口在最前"
                    })
                    .clicked()
                {
                    self.toggle_always_on_top(ui);
                }
                if ui
                    .button(if self.paused {
                        "恢复记录"
                    } else {
                        "暂停记录"
                    })
                    .icon(if self.paused {
                        IconName::Play
                    } else {
                        IconName::Pause
                    })
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label(if self.paused {
                        "恢复记录"
                    } else {
                        "暂停记录"
                    })
                    .tooltip(if self.paused {
                        "恢复记录"
                    } else {
                        "暂停记录"
                    })
                    .clicked()
                {
                    self.toggle_pause();
                }
                if ui
                    .button("设置")
                    .icon(IconName::Settings)
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label("设置")
                    .tooltip("设置")
                    .clicked()
                {
                    self.request_settings(ui);
                }
                ui.column().w(1).h(14).bg(theme.border).children(|_| {});
                self.window_controls(ui);
            });
    }

    /// 最小化、最大化/还原和关闭到托盘，历史页与设置页共用。
    pub(crate) fn window_controls(&mut self, ui: &mut Ui<'_>) {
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
            .small()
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
            .small()
            .ghost()
            .aria_label("关闭到托盘")
            .tooltip("关闭到托盘")
            .clicked()
        {
            self.hide_to_tray();
        }
    }

    fn footer(&mut self, ui: &mut Ui<'_>) {
        let feedback = !matches!(self.status.as_str(), "监听中" | "已暂停记录" | "");
        let width = ui.window_size().0;
        let compact = feedback && (width < 620.0 || self.status.chars().count() > 18);
        ui.separator();
        ui.row()
            .w_fill()
            .px(13)
            .h(34)
            .gap(5)
            .items_center()
            .children(|ui| {
                if feedback {
                    ui.text(&self.status)
                        .muted()
                        .text_sm()
                        .w_fill()
                        .truncate()
                        .tooltip(&self.status);
                } else {
                    if width >= 400.0 {
                        ui.kbd("↑");
                        ui.kbd("↓");
                        ui.text("选择").muted().text_sm();
                        ui.spacer();
                    }
                }
                if !compact {
                    ui.kbd("Enter");
                    ui.text("复制").muted().text_sm();
                    if !feedback {
                        ui.spacer();
                    }
                    ui.kbd("Shift+Enter");
                    ui.text("粘贴").muted().text_sm();
                    if !feedback {
                        ui.spacer();
                    }
                    if width >= 520.0 {
                        ui.kbd("Ctrl");
                        ui.kbd("Enter");
                        ui.text("详情").muted().text_sm();
                        if !feedback {
                            ui.spacer();
                        }
                    }
                }
                ui.kbd("Esc");
                ui.text("隐藏").muted().text_sm();
            });
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    struct Bar(Filter);

    impl cpui::App for Bar {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let stats = Stats {
                total: 100_000,
                images: 4,
                files: 7,
                favorites: 1,
                pinned: 0,
            };
            ui.row()
                .w_fill()
                .px(14)
                .h(40)
                .items_center()
                .children(|ui| {
                    filter_bar(ui, &mut self.0, stats);
                });
        }
    }

    #[test]
    fn all_filters_are_clickable_at_minimum_width() {
        let mut bar = Bar(Filter::All);
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut target = cpui::Offscreen::new(345.0, 40.0, 1.0).unwrap();
        ctx.frame(&mut target, &mut bar);
        for (x, expected) in [
            (110.0, Filter::Images),
            (173.0, Filter::Files),
            (235.0, Filter::Favorites),
            (298.0, Filter::Pinned),
            (45.0, Filter::All),
        ] {
            ctx.input.pointer = Some((x, 20.0));
            ctx.input.pressed = true;
            ctx.frame(&mut target, &mut bar);
            ctx.input.released = true;
            ctx.frame(&mut target, &mut bar);
            assert_eq!(bar.0, expected);
        }
    }
}
