//! 历史记录操作，包括写回剪贴板、粘贴、图片另存和文件定位。

use std::path::Path;

use cpui::{FileDialog, FileDialogOutcome, Ui};

use super::{Action, HistoryApp};
use crate::domain::{HistoryItem, ItemKind};

impl HistoryApp {
    /// 从存储取回带原图的完整记录；列表快照只有缩略图。
    fn load_full_item(&mut self, id: i64) -> Option<HistoryItem> {
        match self.session.get(id) {
            Ok(Some(item)) => Some(item),
            Ok(None) => {
                self.status = "记录已失效".into();
                None
            }
            Err(err) => {
                self.status = format!("读取失败：{err}");
                None
            }
        }
    }

    /// 写回后向原窗口发送一次粘贴；固定窗口时保留面板方便连续取用。
    fn start_paste(&mut self, sequence: u32, expected: Option<String>, ui: &mut Ui<'_>) {
        let keep_open = self.always_on_top;
        let pending = self
            .paste_target
            .ok_or("未找到原输入窗口")
            .and_then(|target| target.begin(sequence, expected, ui.waker()));
        match pending {
            Ok(request) => {
                self.pending_paste = Some(request);
                self.paste_keeps_open = keep_open;
                if keep_open {
                    self.dismiss_detail();
                } else {
                    self.enter_hibernation();
                    ui.hide_window();
                }
            }
            Err(reason) => self.status = reason.into(),
        }
    }

    /// 处理图片「另存为」对话框的选择结果；取消或失败只更新状态栏。
    pub(super) fn finish_image_save(&mut self, ui: &mut Ui<'_>) {
        if self.pending_image_save.is_none() {
            return;
        }
        let chosen = match ui.file_dialog_outcome("save-image") {
            Some(FileDialogOutcome::Chosen(paths)) => paths.first().cloned(),
            Some(FileDialogOutcome::Cancelled) => {
                self.pending_image_save = None;
                self.status = "已取消保存".into();
                return;
            }
            Some(FileDialogOutcome::Unavailable) => {
                self.pending_image_save = None;
                self.status = "系统不支持保存对话框".into();
                return;
            }
            Some(_) => return,
            None => return,
        };
        let Some(path) = chosen else {
            return;
        };
        let Some(id) = self.pending_image_save.take() else {
            return;
        };
        let Some(item) = self.load_full_item(id) else {
            return;
        };
        let Some(png) = item.image.as_deref() else {
            self.status = "图片数据缺失，请重新复制".into();
            return;
        };
        self.status = match std::fs::write(&path, png) {
            Ok(()) => format!("已保存图片到 {}", path.display()),
            Err(err) => format!("保存失败：{err}"),
        };
    }

    pub(crate) fn perform(&mut self, action: Action, ui: &mut Ui<'_>) {
        match action {
            Action::Copy(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                match self.session.write_back(&item) {
                    Ok(_) => {
                        self.paste_keeps_open = false;
                        self.status = "已复制到剪贴板".into();
                        self.enter_hibernation();
                        ui.hide_window();
                    }
                    Err(err) => self.status = format!("写回失败：{err}"),
                }
            }
            Action::Paste(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                let sequence = match self.session.write_back(&item) {
                    Ok(sequence) => sequence,
                    Err(err) => {
                        self.status = format!("写回失败：{err}");
                        return;
                    }
                };
                // 图片没有可复核的文本；文本和文件路径用正文复核。
                let expected = match item.kind {
                    ItemKind::Image => None,
                    _ => Some(item.content.clone()),
                };
                self.start_paste(sequence, expected, ui);
            }
            Action::PasteAsPath(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                if item.kind != ItemKind::Files {
                    self.status = "只有文件记录可以粘贴为路径".into();
                    return;
                }
                let sequence = match self.session.write_text_back(&item.content) {
                    Ok(sequence) => sequence,
                    Err(err) => {
                        self.status = format!("写回失败：{err}");
                        return;
                    }
                };
                self.start_paste(sequence, Some(item.content.clone()), ui);
            }
            Action::CopyPath(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                if item.kind != ItemKind::Files {
                    self.status = "只有文件记录可以复制路径".into();
                    return;
                }
                match self.session.write_text_back(&item.content) {
                    Ok(_) => {
                        self.paste_keeps_open = false;
                        self.status = if item.file_count() > 1 {
                            format!("已复制 {} 条路径", item.file_count())
                        } else {
                            "已复制路径".into()
                        };
                        self.enter_hibernation();
                        ui.hide_window();
                    }
                    Err(err) => self.status = format!("写回失败：{err}"),
                }
            }
            Action::Preview(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                self.status = match self.previews.open(&item) {
                    Ok(()) => "已请求系统打开图片".into(),
                    Err(err) => format!("预览失败：{err}"),
                };
            }
            Action::SaveImage(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                if item.kind != ItemKind::Image {
                    self.status = "只有图片记录可以另存为".into();
                    return;
                }
                self.pending_image_save = Some(id);
                let dialog = FileDialog::save_file()
                    .title("保存图片")
                    .file_name(image_file_name(&item))
                    .filter("PNG 图片", &["png"]);
                ui.show_file_dialog("save-image", dialog);
                self.status = "选择图片保存位置".into();
            }
            Action::RevealFiles(id) => {
                let Some(item) = self.load_full_item(id) else {
                    return;
                };
                let paths: Vec<String> = item.file_paths().iter().map(|p| p.to_string()).collect();
                self.status = match reveal_in_explorer(&paths) {
                    Ok(()) => "已在资源管理器中打开".into(),
                    Err(err) => err,
                };
            }
            Action::Pin(id, pinned) => match self.session.set_pinned(id, pinned) {
                Ok(_) => {
                    self.status = if pinned {
                        "已置顶"
                    } else {
                        "已取消置顶"
                    }
                    .to_string();
                    self.dismiss_detail();
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::Favorite(id, favorite) => match self.session.set_favorite(id, favorite) {
                Ok(_) => {
                    self.status = if favorite {
                        "已收藏"
                    } else {
                        "已取消收藏"
                    }
                    .to_string();
                    self.dismiss_detail();
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::ExcludeSource(id) => {
                let path = self
                    .detail_item
                    .as_ref()
                    .filter(|item| item.id == id)
                    .and_then(|item| item.source_exe.clone())
                    .or_else(|| {
                        self.rows
                            .iter()
                            .find(|row| row.id == id)
                            .and_then(|row| row.source_exe.clone())
                    });
                if let Some(path) = path {
                    self.set_app_excluded(path, true);
                    self.status.clone_from(&self.excluded_apps_status);
                }
            }
            Action::Delete(id) => match self.session.delete(id) {
                Ok(affected) => {
                    self.status = if affected > 0 {
                        "已删除".to_string()
                    } else {
                        "记录不存在".to_string()
                    };
                    self.dismiss_detail();
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::Clear => match self.session.clear(false) {
                Ok(affected) => {
                    self.status = format!("已清空 {affected} 条非置顶记录");
                    self.dismiss_detail();
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
        }
    }
}

/// 另存为对话框里的默认文件名，带尺寸便于区分。
fn image_file_name(item: &HistoryItem) -> String {
    format!(
        "clipboard-{}-{}x{}.png",
        item.id, item.image_width, item.image_height
    )
}

/// 在资源管理器中定位单个文件，或打开多个文件所在文件夹。
fn reveal_in_explorer(paths: &[String]) -> Result<(), String> {
    let Some(first) = paths.first() else {
        return Err("没有可打开的文件".into());
    };
    let path = Path::new(first);
    let mut command = std::process::Command::new("explorer");
    if paths.len() == 1 && path.exists() {
        command.arg("/select,").arg(path);
    } else {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        command.arg(folder);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("无法打开资源管理器：{err}"))
}
