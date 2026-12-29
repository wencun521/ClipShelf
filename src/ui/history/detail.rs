//! 历史记录详情、备注编辑及弹层按键处理。

use cpui::{IconName, Key, Ui};

use crate::app::{Action, HistoryApp};
use crate::domain::{DETAIL_MAX_CHARS, ItemKind};

impl HistoryApp {
    pub(super) fn history_overlays(
        &mut self,
        ui: &mut Ui<'_>,
        open_detail: Option<i64>,
        edit_note: Option<i64>,
    ) {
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
                            if item.truncated {
                                ui.text(format_args!(
                                    "内容较长（{}），预览仅展示前 {} 字；点击「复制」将写回完整原文。",
                                    fmt_byte_size(item.byte_size),
                                    DETAIL_MAX_CHARS
                                ))
                                .muted()
                                .text_sm();
                            }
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
}

fn fmt_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}
