//! 历史窗口：搜索、筛选、列表、详情抽屉与清空确认。

use cpui::{Color, IconName, Key, Ui};

use crate::app::{Action, Filter, HistoryApp};
use crate::domain::ItemKind;
use crate::infrastructure::database::Stats;
use crate::ui::item_menu::{self, MenuChoice, MenuTarget};

const ROW_HEIGHT: f32 = 82.0;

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

impl HistoryApp {
    pub(crate) fn history(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let mut action: Option<Action> = None;
        let mut open_detail: Option<i64> = None;

        self.header(ui);

        let mut query_changed = false;
        ui.row().w_fill().px(14).py(5).children(|ui| {
            ui.row()
                .w_fill()
                .h(40)
                .items_center()
                .px(10)
                .rounded(10)
                .bg(theme.muted)
                .focus_within(|style| style.bg(theme.muted.mix(theme.accent, 0.05)))
                .children(|ui| {
                    query_changed = ui
                        .text_input(&mut self.query)
                        .unframed()
                        .large()
                        .placeholder("搜索剪贴板历史…")
                        .icon(IconName::Search)
                        .autofocus()
                        .clearable()
                        .w_fill()
                        .changed();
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
            .px(14)
            .h(40)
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
        ui.separator();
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
        let selecting =
            !self.detail_open && !ui.is_dialog_open("privacy") && self.menu_row_id.is_none();
        if selecting && ui.take_key(Key::Escape) {
            ui.hide_window();
        }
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
                .row_height(ROW_HEIGHT)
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

                    ui.row().fill().px(6).py(2).children(|ui| {
                        let mut container = ui
                            .row()
                            .fill()
                            .rounded(8)
                            .items_center()
                            .pr(6)
                            .gap(8)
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
                                .h_fill()
                                .rounded(2)
                                .bg(stripe)
                                .children(|_| {});
                            ui.column()
                                .w_fill()
                                .min_w(0)
                                .h_fill()
                                .py(4)
                                .gap(2)
                                .justify_center()
                                .children(|ui| {
                                    // 顶部：类型、大小、时间与操作。
                                    // 固定高度，操作按钮出现/隐藏时不会把下方内容顶得上下跳。
                                    ui.row()
                                        .w_fill()
                                        .h(theme.control_height_sm)
                                        .items_center()
                                        .gap(6)
                                        .children(|ui| {
                                        ui.text(&row.meta)
                                            .muted()
                                            .text_size(12)
                                            .w_fill()
                                            .truncate()
                                            .tooltip(&row.meta);
                                        // 固定宽度，悬停时操作出现也不会让元信息跳动。
                                        ui.row().w(142).items_center().gap(2).children(|ui| {
                                            ui.spacer();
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
                                                let favorite = ui
                                                    .button("收藏")
                                                    .icon(IconName::Star)
                                                    .icon_only()
                                                    .small();
                                                let favorite = if row.favorite {
                                                    favorite.primary()
                                                } else {
                                                    favorite.ghost()
                                                };
                                                if favorite
                                                    .aria_label(if row.favorite {
                                                        "取消收藏"
                                                    } else {
                                                        "收藏"
                                                    })
                                                    .tooltip(if row.favorite {
                                                        "取消收藏"
                                                    } else {
                                                        "收藏"
                                                    })
                                                    .clicked()
                                                {
                                                    action = Some(Action::Favorite(
                                                        row.id,
                                                        !row.favorite,
                                                    ));
                                                }
                                                let pin = ui
                                                    .button("置顶")
                                                    .icon(IconName::Pin)
                                                    .icon_only()
                                                    .small();
                                                let pin = if row.pinned {
                                                    pin.primary()
                                                } else {
                                                    pin.ghost()
                                                };
                                                if pin
                                                    .aria_label(if row.pinned {
                                                        "取消置顶"
                                                    } else {
                                                        "置顶"
                                                    })
                                                    .tooltip(if row.pinned {
                                                        "取消置顶"
                                                    } else {
                                                        "置顶"
                                                    })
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
                                    // 内容：缩略图/类型图标 + 预览。
                                    ui.row().w_fill().items_center().gap(12).children(|ui| {
                                        if let Some(bitmap) = &row.thumbnail {
                                            let (bitmap_w, bitmap_h) = bitmap.size();
                                            let height = 40.0;
                                            let width = (bitmap_w as f32
                                                / bitmap_h.max(1) as f32
                                                * height)
                                                .clamp(24.0, 64.0);
                                            ui.image(bitmap)
                                                .size(width, height)
                                                .alt("图片缩略图");
                                        } else if let Some(bitmap) = row.file_icon() {
                                            // 文件/文件夹优先使用 Windows 真实图标。
                                            ui.image(&bitmap).size(32, 32).alt("文件图标");
                                        } else {
                                            let (icon, tint) = row.icon;
                                            // 让接近背景色的色值图标仍有可辨识的轮廓。
                                            let ink = tint.map_or(theme.foreground, |color| {
                                                color.mix(theme.foreground, 0.32)
                                            });
                                            ui.icon(icon).size(22).text_color(ink);
                                        }
                                        ui.text(&row.preview)
                                            .text_size(15)
                                            .line_height(19)
                                            .line_clamp(2)
                                            .w_fill();
                                    });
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
                    });
                if let Some(target) = target {
                    match ui
                        .context_menu(&response)
                        .children(|ui| item_menu::items(ui, target, true))
                    {
                        Some(Some(choice)) => {
                            self.menu_row_id = None;
                            match choice {
                                MenuChoice::Action(next) => action = Some(next),
                                MenuChoice::Detail(id) => open_detail = Some(id),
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

        // 借用详情而不是每帧克隆正文；字符数、行数和相对时间在打开时已算好。
        let mut sheet_action: Option<Action> = None;
        if let Some(item) = self.detail_item.as_ref() {
            let pin_label = if item.is_pinned {
                "取消置顶"
            } else {
                "置顶"
            };
            let favorite_label = if item.is_favorite {
                "取消收藏"
            } else {
                "收藏"
            };
            let detail_time = self.detail_time.as_str();
            let chars = self.detail_chars;
            let lines = self.detail_lines;
            let kind = item.kind;
            let file_count = item.file_count();
            let bitmap = self.detail_bitmap.as_ref();
            let width = (ui.window_size().0 - 16.0).min(408.0);
            let _ = ui.sheet("detail").title("详情").size(width).children(|ui| {
                ui.column().h_fill().w_fill().gap(10).children(|ui| {
                    ui.row().gap(6).children(|ui| {
                        match kind {
                            ItemKind::Image => ui.badge(format_args!(
                                "图片 · {} × {}",
                                item.image_width, item.image_height
                            )),
                            ItemKind::Files => ui.badge(format_args!("{file_count} 个项目")),
                            ItemKind::Text => {
                                ui.badge(format_args!("{chars} 字符 · {lines} 行"))
                            }
                        };
                        ui.badge(format_args!("{} 次复制", item.copy_count));
                        ui.badge(detail_time);
                    });
                    if kind == ItemKind::Image {
                        ui.scroll()
                            .fill()
                            .w_fill()
                            .bordered()
                            .rounded_md()
                            .bg_muted()
                            .p(12)
                            .children(|ui| {
                                match bitmap {
                                    Some(bitmap) => {
                                        let (image_w, image_h) = bitmap.size();
                                        let mut width = ui.available_width().max(80.0);
                                        let mut height = width * image_h as f32
                                            / image_w.max(1) as f32;
                                        // 过高的长图缩到一屏内，仍然可以滚动查看。
                                        if height > 460.0 {
                                            width *= 460.0 / height;
                                            height = 460.0;
                                        }
                                        ui.image(bitmap)
                                            .size(width, height)
                                            .alt("图片预览");
                                    }
                                    None => {
                                        ui.text("图片数据不可用，请重新复制。").muted();
                                    }
                                }
                            });
                    } else {
                        ui.scroll()
                            .fill()
                            .w_fill()
                            .bordered()
                            .rounded_md()
                            .bg_muted()
                            .p(12)
                            .children(|ui| {
                                ui.column().w_fill().gap(8).children(|ui| {
                                    // 复制的文件里带图片时，先显示图片再列出路径。
                                    if kind == ItemKind::Files
                                        && let Some(bitmap) = bitmap
                                    {
                                        let (image_w, image_h) = bitmap.size();
                                        let mut width = ui.available_width().max(80.0);
                                        let mut height =
                                            width * image_h as f32 / image_w.max(1) as f32;
                                        if height > 240.0 {
                                            width *= 240.0 / height;
                                            height = 240.0;
                                        }
                                        ui.image(bitmap)
                                            .size(width, height)
                                            .alt("图片预览");
                                    }
                                    ui.text(&item.content)
                                        .text_size(13.0)
                                        .line_height(20.0)
                                        .selectable();
                                });
                            });
                    }
                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui.button("复制").icon(IconName::Copy).primary().clicked() {
                            sheet_action = Some(Action::Copy(item.id));
                        }
                        let pin = ui.button(pin_label).icon(IconName::Pin).outline();
                        let pin = if narrow { pin.icon_only().tooltip(pin_label) } else { pin };
                        if pin.clicked() {
                            sheet_action = Some(Action::Pin(item.id, !item.is_pinned));
                        }
                        let favorite = ui.button(favorite_label).icon(IconName::Star).outline();
                        let favorite = if narrow {
                            favorite.icon_only().tooltip(favorite_label)
                        } else {
                            favorite
                        };
                        if favorite.clicked() {
                            sheet_action = Some(Action::Favorite(item.id, !item.is_favorite));
                        }
                        // 详情里的「更多」复用列表右键的同一份动作表。
                        let more = ui
                            .button("更多操作")
                            .icon(IconName::More)
                            .icon_only()
                            .outline()
                            .aria_label("更多操作")
                            .tooltip("更多操作")
                            .response();
                        let menu_target = MenuTarget {
                            id: item.id,
                            kind: item.kind,
                            can_preview: crate::infrastructure::windows::preview::available(item),
                            pinned: item.is_pinned,
                            favorite: item.is_favorite,
                        };
                        if let Some(Some(choice)) = ui
                            .dropdown_menu(&more)
                            .children(|ui| item_menu::items(ui, menu_target, false))
                            && let MenuChoice::Action(next) = choice
                        {
                            sheet_action = Some(next);
                        }
                        ui.spacer();
                        let delete = ui.button("删除").icon(IconName::Trash).ghost();
                        let delete = if narrow { delete.icon_only().tooltip("删除") } else { delete };
                        if delete.clicked() {
                            sheet_action = Some(Action::Delete(item.id));
                        }
                    });
                });
            });
        }
        if let Some(sheet_action) = sheet_action {
            ui.close_dialog("detail");
            self.dismiss_detail();
            self.perform(sheet_action, ui);
        }
        if ui.dialog_dismissed("detail") {
            self.dismiss_detail();
        }

        // 首次启动的隐私提示：确认或关闭后写入标记，之后不再出现。
        if self.privacy_pending {
            let ack = ui.dialog("privacy").title("开始使用前").children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.text("本机会完整保存你复制的文本，包括密码、验证码和令牌。")
                        .font_semibold();
                    ui.text("数据库未加密，只存在这台电脑上，既不上传也不写入日志。")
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

    fn header(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let narrow = ui.window_size().0 < 400.0;
        ui.row()
            .w_fill()
            .drag_window()
            .pl(14)
            .pr(8)
            .pt(8)
            .pb(8)
            .gap(if narrow { 5 } else { 6 })
            .items_center()
            .children(|ui| {
                ui.row()
                    .w(26)
                    .h(26)
                    .center()
                    .bg(theme.accent)
                    .rounded(8)
                    .children(|ui| {
                        ui.icon(IconName::Clipboard)
                            .size(17)
                            .text_color(Color::hex(0xffffff));
                    });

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
                ui.column()
                    .w(7)
                    .h(7)
                    .rounded(4)
                    .bg(dot)
                    .children(|_| {});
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
                let fixed = if on_top { fixed.primary() } else { fixed.ghost() };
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
                    self.request_settings();
                }
                self.window_controls(ui);
            });
    }

    /// 最小化、最大化/还原和关闭到托盘，历史页与设置页共用。
    pub(crate) fn window_controls(&mut self, ui: &mut Ui<'_>) {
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
    }

    fn footer(&mut self, ui: &mut Ui<'_>) {
        let feedback = !matches!(self.status.as_str(), "监听中" | "已暂停记录" | "");
        let compact = feedback && (ui.window_size().0 < 560.0 || self.status.chars().count() > 18);
        ui.separator();
        ui.row()
            .w_fill()
            .px(14)
            .py(9)
            .gap(6)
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
                    ui.kbd("↑");
                    ui.kbd("↓");
                    ui.text("选择").muted().text_sm();
                    ui.spacer();
                }
                if !compact {
                    ui.kbd("Enter");
                    ui.text("复制").muted().text_sm();
                    if !feedback {
                        ui.spacer();
                    }
                    if ui.window_size().0 >= 400.0 {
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
            ui.row().w_fill().px(14).h(40).items_center().children(|ui| {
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
