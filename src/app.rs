//! CPUI 应用：历史窗口、托盘、全局快捷键、单实例，以及剪贴板事件汇入。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use cpui::{
    App, AppControl, Appearance, Bitmap, FileDialog, FileDialogOutcome, IconName, Options, Shortcut,
    Ui, Waker, Window,
};
use cpui_desktop::{
    Error as ShortcutError, Event as ShortcutEvent, GlobalShortcuts, SingleInstance, Tray,
    TrayEvent,
};

use crate::domain::{HistoryItem, ItemKind};
use crate::event::AppEvent;
use crate::infrastructure::database::{self, PreparedRestore, Reply, Scope, Stats};
use crate::infrastructure::windows::autostart;
use crate::infrastructure::windows::clipboard;
use crate::infrastructure::windows::paste::{PendingPaste, Target};
use crate::infrastructure::windows::{preview, shell_icon};
use crate::session::{Session, fmt_absolute_time};

pub const APP_ID: &str = "com.local.clipboard-history";

/// 设置表里保存快捷键的键名，值与 `Shortcut::to_text` 一致。
const SHORTCUT_SETTING: &str = "shortcut";
/// 设置表里保存容量上限的键名，与数据库初始化时的默认值同名。
const CAPACITY_SETTING: &str = "capacity";
/// 首次使用的隐私提示是否已确认。
const PRIVACY_SETTING: &str = "privacy_ack";
/// 设置表里保存的主题偏好，值为 `system`、`light` 或 `dark`。
pub(crate) const APPEARANCE_SETTING: &str = "appearance";
/// 设置表里保存的窗口固定偏好，值为 `1` 或 `0`。
pub(crate) const ALWAYS_ON_TOP_SETTING: &str = "always_on_top";
const HIDE_ON_BLUR_SETTING: &str = "hide_on_blur";
const TIMED_PAUSE_ENABLED_SETTING: &str = "timed_pause_enabled";
const TIMED_PAUSE_MINUTES_SETTING: &str = "timed_pause_minutes";
const DEFAULT_TIMED_PAUSE_MINUTES: i64 = 15;
pub(crate) const TIMED_PAUSE_RANGE: std::ops::RangeInclusive<i64> = 1..=1_440;
pub(crate) const DEFAULT_SHORTCUT: &str = "mod-shift-v";
const SHORTCUT_DESCRIPTION: &str = "唤出 ClipShelf";

/// 容量上限的可设置范围，避免用户填出 0 或过大的值。
pub(crate) const CAPACITY_MIN: i64 = 100;
pub(crate) const CAPACITY_MAX: i64 = 100_000;

/// 托盘右键菜单所在的小窗口。
const TRAY_MENU_WINDOW: &str = "tray-menu";
/// 托盘菜单的宽和基础高度，定时暂停启用时增加一行。
const TRAY_MENU_SIZE: (f32, f32) = (216.0, 129.0);
const RETENTION_CHECK_INTERVAL: Duration = Duration::from_secs(3_600);

/// 独立的设置窗口：左侧分类导航，右侧设置内容。
const SETTINGS_WINDOW: &str = "settings";
/// 设置窗口的默认与最小尺寸，逻辑像素。
const SETTINGS_SIZE: (f32, f32) = (640.0, 520.0);
const SETTINGS_MIN_SIZE: (f32, f32) = (520.0, 420.0);

/// 历史列表的筛选条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    All,
    Images,
    Files,
    Favorites,
    Pinned,
}

impl Filter {
    fn scope(self) -> Scope {
        match self {
            Self::All => Scope::All,
            Self::Images => Scope::Images,
            Self::Files => Scope::Files,
            Self::Favorites => Scope::Favorites,
            Self::Pinned => Scope::Pinned,
        }
    }
}

/// 设置页左侧导航的分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    Shortcut,
    Recording,
    ExcludedApps,
    Capacity,
    Storage,
    Startup,
    Appearance,
    About,
}

const PAGE_SIZE: u32 = 50;

/// 列表行的展示快照，只在数据变化时重建，界面每帧直接读取。
pub(crate) struct RowView {
    pub(crate) id: i64,
    pub(crate) kind: ItemKind,
    pub(crate) preview: String,
    pub(crate) phrase_name: Option<String>,
    pub(crate) source_exe: Option<String>,
    pub(crate) can_preview: bool,
    pub(crate) icon: (cpui::IconName, Option<cpui::Color>),
    pub(crate) type_label: &'static str,
    pub(crate) time: String,
    pub(crate) pinned: bool,
    pub(crate) favorite: bool,
    /// 图片记录的缩略图，构建行时解码一次。
    pub(crate) thumbnail: Option<Bitmap>,
    /// 文件记录的第一个路径，用于按需读取 Windows 文件图标。
    file_path: Option<String>,
}

impl RowView {
    fn from_item(item: &HistoryItem) -> Self {
        let preview = match item.kind {
            ItemKind::Image => "缩略图不可用".into(),
            _ => item.preview(240),
        };
        let file_paths = item.file_paths();
        let file_path = file_paths.first().map(|path| (*path).to_string());
        let (icon, tint) = match item.kind {
            ItemKind::Image => (IconName::Image, None),
            ItemKind::Files if file_paths.len() > 1 => (IconName::Files, None),
            ItemKind::Files => (
                crate::ui::content_icon::file_icon(file_path.as_deref().unwrap_or("")),
                None,
            ),
            ItemKind::Text => crate::ui::content_icon::classify(&preview),
        };
        let time = fmt_absolute_time(item.last_copied_at);
        let can_preview = preview::available(item);
        let type_label = match item.kind {
            ItemKind::Text => crate::ui::content_icon::label(icon),
            ItemKind::Image => "图片",
            ItemKind::Files if icon == IconName::Folder => "文件夹",
            ItemKind::Files => "文件",
        };
        Self {
            id: item.id,
            kind: item.kind,
            icon: (icon, tint),
            preview,
            phrase_name: item.phrase_name.clone(),
            source_exe: item.source_exe.clone(),
            can_preview,
            type_label,
            time,
            pinned: item.is_pinned,
            favorite: item.is_favorite,
            thumbnail: item
                .thumbnail
                .as_deref()
                .and_then(|png| Bitmap::from_png(png).ok()),
            file_path,
        }
    }

    /// 按需读取 Windows 文件图标；同一路径会缓存，缩略图优先。
    pub(crate) fn file_icon(&self) -> Option<Bitmap> {
        shell_icon::for_path(Path::new(self.file_path.as_deref()?))
    }
}

/// 窗口内的用户操作，先收集再执行，避免在列表闭包里可变借用整个应用状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Copy(i64),
    Paste(i64),
    /// 把文件记录的路径作为文本写回并粘贴。
    PasteAsPath(i64),
    /// 把文件记录的路径作为文本写回剪贴板。
    CopyPath(i64),
    /// 用系统保存对话框把图片另存为 PNG。
    SaveImage(i64),
    Preview(i64),
    /// 在资源管理器中定位文件或打开所在文件夹。
    RevealFiles(i64),
    Pin(i64, bool),
    Favorite(i64, bool),
    ExcludeSource(i64),
    Delete(i64),
    Clear,
}

pub(crate) struct NoteEditor {
    pub(crate) id: i64,
    pub(crate) original: String,
    pub(crate) draft: String,
    pub(crate) error: Option<String>,
}

pub struct HistoryApp {
    pub(crate) session: Session,
    events: Receiver<AppEvent>,
    instance: SingleInstance,
    shortcuts: GlobalShortcuts,
    pub(crate) shortcut: Shortcut,
    shortcut_registered: bool,
    pub(crate) capturing_shortcut: bool,
    capture_restore: bool,
    pub(crate) settings_section: SettingsSection,
    pub(crate) excluded_apps: Vec<String>,
    pub(crate) excluded_apps_status: String,
    /// 设置页展示的容量上限与改动反馈。
    pub(crate) capacity: i64,
    pub(crate) capacity_status: String,
    pub(crate) retention_days: i64,
    pub(crate) retention_status: String,
    retention_timer: Option<BackgroundDeadline>,
    /// 开机启动的当前状态与改动反馈。
    pub(crate) autostart: bool,
    pub(crate) autostart_status: String,
    /// 主题偏好与保存反馈；启动时从设置表恢复。
    pub(crate) appearance: Appearance,
    pub(crate) appearance_status: String,
    /// 主窗口是否固定在其他窗口之前，启动时从设置表恢复。
    pub(crate) always_on_top: bool,
    pub(crate) hide_on_blur: bool,
    pub(crate) hide_on_blur_status: String,
    main_window_focused: bool,
    pub(crate) focus_search_pending: bool,
    /// 存储设置：当前数据库位置、是否由环境变量固定，以及改动反馈。
    pub(crate) storage_path: String,
    pub(crate) storage_locked: bool,
    pub(crate) storage_status: String,
    pub(crate) prepared_restore: Option<PreparedRestore>,
    /// 首次启动时是否还需要展示隐私提示。
    pub(crate) privacy_pending: bool,
    pub(crate) shortcut_status: String,
    tray: Option<Tray>,
    pub(crate) tray_menu_focused: bool,
    pub(crate) show_main_pending: bool,
    pub(crate) quit_pending: bool,
    waker: Option<Waker>,
    pub(crate) query: String,
    pub(crate) items: Vec<HistoryItem>,
    pub(crate) rows: Vec<RowView>,
    pub(crate) total: i64,
    pub(crate) stats: Stats,
    pub(crate) filter: Filter,
    pub(crate) selected: usize,
    pub(crate) status: String,
    pub(crate) paused: bool,
    pub(crate) timed_pause_enabled: bool,
    pub(crate) timed_pause_minutes: i64,
    pub(crate) timed_pause_status: String,
    pause_timer: Option<BackgroundDeadline>,
    resumed_at: Option<Instant>,
    pub(crate) detail_item: Option<HistoryItem>,
    pub(crate) note_editor: Option<NoteEditor>,
    /// 图片记录详情里的大图，打开详情时解码一次。
    pub(crate) detail_bitmap: Option<Bitmap>,
    previews: preview::PreviewFiles,
    pub(crate) detail_open: bool,
    /// 已打开系统保存对话框的图片记录，等待用户选择路径。
    pending_image_save: Option<i64>,
    /// 当前右键菜单对应的记录；菜单打开期间每帧都要重新声明。
    pub(crate) menu_row_id: Option<i64>,
    pub(crate) hovered_row: Option<i64>,
    dirty: bool,
    paste_target: Option<Target>,
    pub(crate) keyboard_paste: Option<i64>,
    pending_paste: Option<PendingPaste>,
    /// 窗口固定时的双击粘贴不隐藏面板，等待逻辑按「已隐藏」处理。
    paste_keeps_open: bool,
    hide_requested: bool,
    quitting: bool,
}

/// 即使所有窗口都隐藏，也能在到期时唤醒主循环。丢弃计时器会取消等待。
struct BackgroundDeadline {
    at: Instant,
    _cancel: Sender<()>,
}

impl BackgroundDeadline {
    fn start(delay: Duration, waker: Waker) -> Self {
        let at = Instant::now() + delay;
        let (cancel, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            if matches!(
                receiver.recv_timeout(at.saturating_duration_since(Instant::now())),
                Err(RecvTimeoutError::Timeout)
            ) {
                waker.wake();
            }
        });
        Self {
            at,
            _cancel: cancel,
        }
    }
}

pub struct Setup {
    pub session: Session,
    pub events: Receiver<AppEvent>,
    pub instance: SingleInstance,
    pub shortcuts: GlobalShortcuts,
    pub shortcut: Shortcut,
    pub shortcut_error: Option<String>,
    pub appearance: Appearance,
    pub always_on_top: bool,
}

impl HistoryApp {
    pub fn new(setup: Setup) -> Self {
        let status = match &setup.shortcut_error {
            Some(err) => format!("全局快捷键注册失败：{err}"),
            None => "监听中".to_string(),
        };
        let shortcut_registered = setup.shortcut_error.is_none();
        // 首次启动读取一次：没有确认记录就展示隐私提示。
        let privacy_pending = setup
            .session
            .setting(PRIVACY_SETTING)
            .ok()
            .flatten()
            .as_deref()
            != Some("1");
        let hide_on_blur = setup
            .session
            .setting(HIDE_ON_BLUR_SETTING)
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let retention_days = database::retention_days(
            setup
                .session
                .setting(database::RETENTION_SETTING)
                .ok()
                .flatten()
                .as_deref(),
        );
        let timed_pause_enabled = setup.session.setting(TIMED_PAUSE_ENABLED_SETTING)
            .ok().flatten().as_deref() != Some("0");
        let timed_pause_minutes = setup.session.setting(TIMED_PAUSE_MINUTES_SETTING)
            .ok().flatten().and_then(|value| value.parse().ok())
            .filter(|minutes| TIMED_PAUSE_RANGE.contains(minutes))
            .unwrap_or(DEFAULT_TIMED_PAUSE_MINUTES);
        Self {
            session: setup.session,
            events: setup.events,
            instance: setup.instance,
            shortcuts: setup.shortcuts,
            shortcut: setup.shortcut,
            shortcut_registered,
            capturing_shortcut: false,
            capture_restore: false,
            settings_section: SettingsSection::Shortcut,
            excluded_apps: Vec::new(),
            excluded_apps_status: String::new(),
            capacity: database::DEFAULT_CAPACITY,
            capacity_status: String::new(),
            retention_days,
            retention_status: String::new(),
            retention_timer: None,
            autostart: false,
            autostart_status: String::new(),
            appearance: setup.appearance,
            appearance_status: String::new(),
            always_on_top: setup.always_on_top,
            hide_on_blur,
            hide_on_blur_status: String::new(),
            main_window_focused: false,
            focus_search_pending: true,
            storage_path: String::new(),
            storage_locked: false,
            storage_status: String::new(),
            prepared_restore: None,
            privacy_pending,
            shortcut_status: String::new(),
            tray: None,
            tray_menu_focused: false,
            show_main_pending: false,
            quit_pending: false,
            waker: None,
            query: String::new(),
            items: Vec::new(),
            rows: Vec::new(),
            total: 0,
            stats: Stats::default(),
            filter: Filter::All,
            selected: 0,
            status,
            paused: false,
            timed_pause_enabled,
            timed_pause_minutes,
            timed_pause_status: String::new(),
            pause_timer: None,
            resumed_at: None,
            detail_item: None,
            note_editor: None,
            detail_bitmap: None,
            previews: Default::default(),
            detail_open: false,
            pending_image_save: None,
            menu_row_id: None,
            hovered_row: None,
            dirty: true,
            paste_target: Target::capture(),
            keyboard_paste: None,
            pending_paste: None,
            paste_keeps_open: false,
            hide_requested: false,
            quitting: false,
        }
    }

    /// 从存储线程重新取第一页记录；查询为空时按时间倒序。
    pub fn refresh(&mut self) {
        let scope = self.filter.scope();
        let reply = if self.query.trim().is_empty() {
            self.session.list(0, PAGE_SIZE, scope)
        } else {
            self.session
                .search(self.query.trim(), 0, PAGE_SIZE, scope)
        };
        match reply {
            Ok((items, total)) => {
                self.rows = items.iter().map(RowView::from_item).collect();
                self.items = items;
                self.total = total;
                if self.selected >= self.items.len() {
                    self.selected = self.items.len().saturating_sub(1);
                }
            }
            Err(err) => self.status = format!("读取失败：{err}"),
        }
        match self.session.counts() {
            Ok(stats) => self.stats = stats,
            Err(err) => self.status = format!("读取失败：{err}"),
        }
        self.dirty = false;
    }

    /// 在现有列表后面追加一页。
    pub(crate) fn load_more(&mut self) {
        if self.items.len() as i64 >= self.total {
            return;
        }
        let offset = self.items.len() as u32;
        let scope = self.filter.scope();
        let reply = if self.query.trim().is_empty() {
            self.session.list(offset, PAGE_SIZE, scope)
        } else {
            self.session
                .search(self.query.trim(), offset, PAGE_SIZE, scope)
        };
        match reply {
            Ok((items, total)) => {
                self.rows
                    .extend(items.iter().map(RowView::from_item));
                self.items.extend(items);
                self.total = total;
            }
            Err(err) => self.status = format!("加载失败：{err}"),
        }
    }

    /// 打开详情；记录已被删除时不打开。元信息在打开时算一次，避免每帧扫描全文。
    /// 图片记录同时取回原图并解码成位图。
    pub(crate) fn open_detail(&mut self, id: i64) -> bool {
        let item = match self.session.get(id) {
            Ok(Some(item)) => item,
            Ok(None) => return false,
            Err(err) => {
                self.status = format!("读取失败：{err}");
                return false;
            }
        };
        self.detail_bitmap = item
            .image
            .as_deref()
            .and_then(|png| Bitmap::from_png(png).ok());
        self.detail_item = Some(item);
        self.detail_open = true;
        true
    }

    pub(crate) fn open_note_editor(&mut self, id: i64) -> bool {
        let note = self
            .detail_item
            .as_ref()
            .filter(|item| item.id == id)
            .map(|item| &item.phrase_name)
            .or_else(|| {
                self.rows
                    .iter()
                    .find(|row| row.id == id)
                    .map(|row| &row.phrase_name)
            });
        let Some(note) = note else {
            self.status = "记录已失效".into();
            return false;
        };
        let original = note.clone().unwrap_or_default();
        self.note_editor = Some(NoteEditor {
            id,
            draft: original.clone(),
            original,
            error: None,
        });
        true
    }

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
                self.dismiss_detail();
                if !keep_open {
                    ui.hide_window();
                }
            }
            Err(reason) => self.status = reason.into(),
        }
    }

    /// 处理图片「另存为」对话框的选择结果；取消或失败只更新状态栏。
    fn finish_image_save(&mut self, ui: &mut Ui<'_>) {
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
                        self.dismiss_detail();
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
                        self.dismiss_detail();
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
            Action::Pin(id, pinned) => {
                match self.session.set_pinned(id, pinned) {
                    Ok(_) => {
                        self.status = if pinned { "已置顶" } else { "已取消置顶" }.to_string();
                        self.detail_open = false;
                        self.refresh();
                    }
                    Err(err) => self.status = err,
                }
            }
            Action::Favorite(id, favorite) => {
                match self.session.set_favorite(id, favorite) {
                    Ok(_) => {
                        self.status = if favorite {
                            "已收藏"
                        } else {
                            "已取消收藏"
                        }
                        .to_string();
                        self.detail_open = false;
                        self.refresh();
                    }
                    Err(err) => self.status = err,
                }
            }
            Action::ExcludeSource(id) => {
                let path = self
                    .detail_item
                    .as_ref()
                    .filter(|item| item.id == id)
                    .or_else(|| self.items.iter().find(|item| item.id == id))
                    .and_then(|item| item.source_exe.clone());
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
                    self.detail_open = false;
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::Clear => match self.session.clear(false) {
                Ok(affected) => {
                    self.status = format!("已清空 {affected} 条非置顶记录");
                    self.detail_open = false;
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
        }
    }

    pub(crate) fn toggle_pause(&mut self) {
        if self.paused {
            self.resume_recording(Instant::now());
        } else {
            self.paused = true;
            self.status = "已暂停记录".into();
        }
    }

    pub(crate) fn pause_for(&mut self, waker: Waker) {
        if !self.timed_pause_enabled {
            return;
        }
        self.paused = true;
        self.pause_timer = Some(BackgroundDeadline::start(
            Duration::from_secs(self.timed_pause_minutes as u64 * 60),
            waker,
        ));
        self.status = "已启用定时暂停".into();
    }

    pub(crate) fn timed_pause_active(&self) -> bool {
        self.pause_timer.is_some()
    }

    pub(crate) fn cancel_timed_pause(&mut self) {
        if self.timed_pause_active() {
            self.resume_recording(Instant::now());
            self.timed_pause_status = "已取消定时暂停，恢复记录".into();
        }
    }

    pub(crate) fn apply_timed_pause_enabled(&mut self, enabled: bool) {
        let value = if enabled { "1" } else { "0" };
        if let Err(err) = self.session.set_setting(TIMED_PAUSE_ENABLED_SETTING, value) {
            self.timed_pause_status = format!("保存失败：{err}");
            return;
        }
        self.timed_pause_enabled = enabled;
        self.timed_pause_status.clear();
        if !enabled {
            self.cancel_timed_pause();
        }
    }

    pub(crate) fn apply_timed_pause_minutes(&mut self, minutes: i64) {
        let minutes = minutes.clamp(*TIMED_PAUSE_RANGE.start(), *TIMED_PAUSE_RANGE.end());
        self.timed_pause_status = match self.session.set_setting(TIMED_PAUSE_MINUTES_SETTING, &minutes.to_string()) {
            Ok(()) => {
                self.timed_pause_minutes = minutes;
                format!("已保存，下次定时暂停 {minutes} 分钟")
            }
            Err(err) => format!("保存失败：{err}"),
        };
    }

    fn resume_recording(&mut self, at: Instant) {
        self.paused = false;
        self.pause_timer = None;
        self.resumed_at = Some(at);
        self.status = "监听中".into();
    }

    fn expire_pause(&mut self, now: Instant) {
        if let Some(timer) = &self.pause_timer
            && now >= timer.at
        {
            self.resume_recording(timer.at);
        }
    }

    fn wire_sources(&mut self, app: &mut AppControl<'_>) {
        let waker = app.waker();
        self.instance.wake_with(waker.clone());
        self.shortcuts.wake_with(waker.clone());
        clipboard::set_waker(waker.clone());
        self.waker = Some(waker);
    }

    fn show_window(&mut self, app: &mut AppControl<'_>) {
        if !app.windows().contains(&Window::MAIN) {
            return;
        }
        if !app.is_window_visible(Window::MAIN) {
            self.main_window_focused = false;
        }
        let menu = Window::named(TRAY_MENU_WINDOW);
        if app.windows().contains(&menu) {
            app.close_window(menu);
        }
        // 每次呼出都刷新相对时间和最新记录。
        self.paste_target = Target::capture();
        self.keyboard_paste = None;
        self.pending_paste = None;
        self.paste_keeps_open = false;
        self.menu_row_id = None;
        self.hovered_row = None;
        self.focus_search_pending = true;
        self.dirty = true;
        app.show_window(Window::MAIN);
        app.focus_window(Window::MAIN);
    }

    /// 在鼠标位置打开 CPUI 绘制的托盘菜单窗口。
    fn open_tray_menu(&mut self, app: &mut AppControl<'_>, cursor_x: i32, cursor_y: i32) {
        let height = TRAY_MENU_SIZE.1 + if self.timed_pause_enabled { 28.0 } else { 0.0 };
        let (x, y) = tray_menu_position(cursor_x, cursor_y, height);
        self.tray_menu_focused = false;
        self.dismiss_detail();
        let options = Options::new("ClipShelf")
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .focused(true)
            .appearance(self.appearance)
            .position(x, y)
            .size(TRAY_MENU_SIZE.0, height);
        app.open_window(Window::named(TRAY_MENU_WINDOW), options);
    }

    fn toggle_window(&mut self, app: &mut AppControl<'_>) {
        if app.is_window_visible(Window::MAIN) {
            self.keyboard_paste = None;
            self.dismiss_detail();
            self.cancel_capture();
            app.hide_window(Window::MAIN);
        } else {
            self.show_window(app);
        }
    }

    /// 收起主窗口弹层并释放详情预览。
    pub(crate) fn dismiss_detail(&mut self) {
        self.detail_open = false;
        self.detail_item = None;
        self.note_editor = None;
        self.detail_bitmap = None;
    }

    pub(crate) fn hide_to_tray(&mut self) {
        self.keyboard_paste = None;
        self.hide_requested = true;
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }

    pub(crate) fn request_settings(&mut self, ui: &mut Ui<'_>) {
        self.keyboard_paste = None;
        self.dismiss_detail();
        self.menu_row_id = None;
        self.shortcut_status.clear();
        self.capacity_status.clear();
        self.retention_status.clear();
        self.timed_pause_status.clear();
        self.autostart_status.clear();
        self.appearance_status.clear();
        self.hide_on_blur_status.clear();
        self.storage_status.clear();
        self.storage_path = database::db_path().display().to_string();
        self.storage_locked = database::path_is_overridden();
        self.reload_history_settings();
        self.autostart = autostart::enabled();
        // 在本帧末尾创建设置窗口；已打开时 CPUI 只会把它提到最前。
        let options = Options::new("ClipShelf 设置")
            .decorations(false)
            .appearance(self.appearance)
            // 主窗口固定在最前时，设置窗口也要压住它，避免被挡住。
            .always_on_top(self.always_on_top)
            .size(SETTINGS_SIZE.0, SETTINGS_SIZE.1)
            .min_size(SETTINGS_MIN_SIZE.0, SETTINGS_MIN_SIZE.1)
            .centered()
            .icon(crate::ui::brand::icon().clone())
            .app_id(APP_ID);
        ui.open_window(Window::named(SETTINGS_WINDOW), options);
    }

    fn reload_history_settings(&mut self) {
        self.capacity = self
            .session
            .setting(CAPACITY_SETTING)
            .ok()
            .flatten()
            .and_then(|value| value.parse().ok())
            .unwrap_or(database::DEFAULT_CAPACITY);
        self.retention_days = database::retention_days(
            self.session
                .setting(database::RETENTION_SETTING)
                .ok()
                .flatten()
                .as_deref(),
        );
        if self.retention_days == 0 {
            self.retention_timer = None;
        }
        self.excluded_apps_status.clear();
        match self.session.excluded_apps() {
            Ok(apps) => self.excluded_apps = apps,
            Err(err) => self.excluded_apps_status = format!("读取排除列表失败：{err}"),
        }
    }

    pub(crate) fn set_app_excluded(&mut self, path: String, excluded: bool) {
        self.excluded_apps_status = match self.session.set_app_excluded(path, excluded) {
            Ok(apps) => {
                self.excluded_apps = apps;
                if excluded {
                    "已排除该应用".into()
                } else {
                    "已恢复记录该应用".into()
                }
            }
            Err(err) => format!("保存排除列表失败：{err}"),
        };
    }

    /// 录制阶段先取消全局注册，避免新组合键被旧快捷键抢先处理。
    pub(crate) fn begin_capture(&mut self) {
        if self.capturing_shortcut {
            return;
        }
        self.capture_restore = self.shortcut_registered;
        if self.shortcut_registered {
            self.shortcuts.unregister(self.shortcut);
            self.shortcut_registered = false;
        }
        self.capturing_shortcut = true;
        self.shortcut_status = "请按下新的组合键，Esc 取消。".into();
    }

    /// 退出录制并恢复原快捷键；已在录制中修改成功时不再恢复。
    pub(crate) fn cancel_capture(&mut self) {
        if !self.capturing_shortcut {
            return;
        }
        self.capturing_shortcut = false;
        self.shortcut_status.clear();
        let restore = std::mem::take(&mut self.capture_restore);
        if restore {
            match self.shortcuts.register(self.shortcut, SHORTCUT_DESCRIPTION) {
                Ok(()) => self.shortcut_registered = true,
                Err(err) => {
                    self.shortcut_registered = false;
                    self.shortcut_status = format!("原快捷键恢复失败：{err}");
                }
            }
        }
    }

    pub(crate) fn apply_shortcut(&mut self, shortcut: Shortcut) {
        match self.shortcuts.register(shortcut, SHORTCUT_DESCRIPTION) {
            Ok(()) => {
                self.shortcut = shortcut;
                self.shortcut_registered = true;
                self.capturing_shortcut = false;
                self.capture_restore = false;
                self.shortcut_status = format!("已设为 {shortcut}，立即生效。");
                self.persist_shortcut();
            }
            Err(err) => {
                self.shortcut_status =
                    format!("{}，请换一个组合键。", describe_shortcut_error(shortcut, &err));
            }
        }
    }

    /// 在不改变设置的前提下注册新快捷键，失败时恢复原来的注册。
    fn swap_shortcut(&mut self, shortcut: Shortcut) -> Result<(), ShortcutError> {
        let previous = self.shortcut;
        let was_registered = self.shortcut_registered;
        if was_registered {
            self.shortcuts.unregister(previous);
        }
        match self.shortcuts.register(shortcut, SHORTCUT_DESCRIPTION) {
            Ok(()) => {
                self.shortcut = shortcut;
                self.shortcut_registered = true;
                Ok(())
            }
            Err(err) => {
                if was_registered {
                    let _ = self.shortcuts.register(previous, SHORTCUT_DESCRIPTION);
                }
                Err(err)
            }
        }
    }

    fn persist_shortcut(&mut self) {
        let Some(text) = self.shortcut.to_text() else {
            self.shortcut_status = "快捷键已生效，但无法保存，重启后将恢复默认。".into();
            return;
        };
        if let Err(err) = self.session.set_setting(SHORTCUT_SETTING, &text) {
            self.shortcut_status = format!("快捷键已生效，但保存失败：{err}");
        }
    }

    pub(crate) fn reset_shortcut(&mut self) {
        let Some(default) = Shortcut::parse(DEFAULT_SHORTCUT) else {
            return;
        };
        if self.capturing_shortcut {
            self.cancel_capture();
        }
        if default == self.shortcut && self.shortcut_registered {
            self.shortcut_status = "已经是默认快捷键。".into();
            return;
        }
        match self.swap_shortcut(default) {
            Ok(()) => {
                self.shortcut_status = format!("已恢复默认：{default}");
                self.persist_shortcut();
            }
            Err(err) => self.shortcut_status = describe_shortcut_error(default, &err),
        }
    }

    /// 保存容量上限并立即清理超出部分，避免旧记录要等下一次复制才被删掉。
    pub(crate) fn apply_capacity(&mut self, capacity: i64) {
        let capacity = capacity.clamp(CAPACITY_MIN, CAPACITY_MAX);
        self.capacity = capacity;
        if let Err(err) = self.session.set_setting(CAPACITY_SETTING, &capacity.to_string()) {
            self.capacity_status = format!("保存失败：{err}");
            return;
        }
        match self.session.trim() {
            Ok(0) => self.capacity_status = format!("已保存：最多保留 {capacity} 条"),
            Ok(evicted) => {
                self.capacity_status = format!("已保存：最多保留 {capacity} 条，清理 {evicted} 条旧记录");
                self.refresh();
            }
            Err(err) => self.capacity_status = format!("已保存，但清理失败：{err}"),
        }
    }

    pub(crate) fn apply_retention(&mut self, days: i64) {
        self.retention_status = match self.session.set_retention(days) {
            Ok(affected) => {
                self.retention_days = days;
                self.retention_timer = None;
                if affected != 0 {
                    self.refresh();
                }
                if let Some(waker) = &self.waker {
                    waker.wake();
                }
                if affected == 0 {
                    "已保存保留期限".into()
                } else {
                    format!("已保存保留期限，清理 {affected} 条过期记录")
                }
            }
            Err(err) => format!("保存失败：{err}"),
        };
    }

    /// 写入或删除当前用户的启动项；失败时保留原来的开关状态。
    pub(crate) fn apply_autostart(&mut self, enabled: bool) {
        match autostart::set(enabled) {
            Ok(()) => {
                self.autostart = enabled;
                self.autostart_status = if enabled {
                    "已启用：登录 Windows 后在托盘启动".to_string()
                } else {
                    "已关闭开机启动".to_string()
                };
            }
            Err(err) => self.autostart_status = format!("设置失败：{err}"),
        }
    }

    /// 立即切换主题并写入设置；保存失败时主题仍然生效，只提示错误。
    pub(crate) fn apply_appearance(&mut self, appearance: Appearance, ui: &mut Ui<'_>) {
        self.appearance = appearance;
        ui.set_appearance(appearance);
        self.appearance_status = match self
            .session
            .set_setting(APPEARANCE_SETTING, appearance_setting_value(appearance))
        {
            Ok(()) => format!("已切换为「{}」，重启后保持。", appearance_label(appearance)),
            Err(err) => format!("已切换，但保存失败：{err}"),
        };
    }

    pub(crate) fn apply_hide_on_blur(&mut self, enabled: bool) {
        let value = if enabled { "1" } else { "0" };
        match self.session.set_setting(HIDE_ON_BLUR_SETTING, value) {
            Ok(()) => {
                self.hide_on_blur = enabled;
                self.hide_on_blur_status.clear();
            }
            Err(err) => self.hide_on_blur_status = format!("保存失败：{err}"),
        }
    }

    /// 把主窗口固定在最前或取消固定，并写入设置；保存失败时窗口状态仍然生效。
    pub(crate) fn toggle_always_on_top(&mut self, ui: &mut Ui<'_>) {
        self.always_on_top = !self.always_on_top;
        ui.set_always_on_top(self.always_on_top);
        self.status = if self.always_on_top {
            "窗口已固定在最前".to_string()
        } else {
            "已取消窗口固定".to_string()
        };
        let value = if self.always_on_top { "1" } else { "0" };
        if let Err(err) = self.session.set_setting(ALWAYS_ON_TOP_SETTING, value) {
            self.status = format!("窗口固定状态保存失败：{err}");
        }
    }

    /// 把数据库迁移到 `target` 并立即切换；结果写入存储分类的反馈。
    pub(crate) fn relocate_storage(&mut self, target: PathBuf) {
        if target == database::db_path() {
            self.storage_status = "数据库已经在该位置。".into();
            return;
        }
        match self.session.move_database(&target) {
            Ok(()) => {
                self.storage_path = target.display().to_string();
                self.storage_status = format!("已迁移并切换到 {}", self.storage_path);
                self.refresh();
            }
            Err(err) => self.storage_status = format!("切换失败：{err}"),
        }
    }

    pub(crate) fn restore_backup(&mut self) {
        let Some(backup) = self.prepared_restore.take() else {
            return;
        };
        self.storage_status = match self.session.restore_backup(backup) {
            Ok(previous_backup) => {
                self.dismiss_detail();
                self.pending_image_save = None;
                self.menu_row_id = None;
                self.hovered_row = None;
                self.keyboard_paste = None;
                self.pending_paste = None;
                self.query.clear();
                self.filter = Filter::All;
                self.selected = 0;
                self.reload_history_settings();
                self.refresh();
                format!(
                    "恢复完成。恢复前的备份保存在 {}。部分设置将在下次启动时生效。",
                    previous_backup.display()
                )
            }
            Err(err) => format!("恢复失败：{err}"),
        };
    }

    /// 隐私提示确认后写入标记，之后不再出现。
    pub(crate) fn acknowledge_privacy(&mut self) {
        self.privacy_pending = false;
        if let Err(err) = self.session.set_setting(PRIVACY_SETTING, "1") {
            self.status = format!("隐私提示状态保存失败：{err}");
        }
    }

    pub(crate) fn close_settings(&mut self) {
        self.prepared_restore = None;
        self.cancel_capture();
        self.shortcut_status.clear();
    }
}

impl App for HistoryApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == Window::named(TRAY_MENU_WINDOW) {
            self.tray_menu(ui);
        } else if ui.window() == Window::named(SETTINGS_WINDOW) {
            self.hovered_row = None;
            self.settings_page(ui);
        } else {
            let focused = ui.window_focused();
            let lost_focus = std::mem::replace(&mut self.main_window_focused, focused) && !focused;
            // 图片保存对话框会临时接管主窗口的焦点。
            let saving_image = self.pending_image_save.is_some();
            self.finish_image_save(ui);
            if self.hide_on_blur && lost_focus && !saving_image {
                self.keyboard_paste = None;
                self.dismiss_detail();
                ui.hide_window();
                return;
            }
            self.history(ui);
        }
    }

    /// 关闭按钮收进托盘，不结束进程；真正退出由托盘菜单发起。
    fn close_requested(&mut self, window: Window) -> bool {
        if window == Window::named(TRAY_MENU_WINDOW) {
            return true;
        }
        if window == Window::named(SETTINGS_WINDOW) {
            // 设置窗口直接关闭；退出录制，避免全局快捷键一直处于停用状态。
            self.close_settings();
            return true;
        }
        if self.quitting {
            return true;
        }
        self.hide_to_tray();
        false
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.waker.is_none() {
            self.wire_sources(app);
        }

        let now = Instant::now();
        self.expire_pause(now);
        if self.retention_days != 0
            && self.retention_timer.as_ref().is_none_or(|timer| now >= timer.at)
        {
            match self.session.trim_expired() {
                Ok(affected) => self.dirty |= affected != 0,
                Err(err) => self.status = format!("清理过期记录失败：{err}"),
            }
            self.retention_timer = Some(BackgroundDeadline::start(
                RETENTION_CHECK_INTERVAL,
                app.waker(),
            ));
        }

        for activation in self.instance.activations() {
            let _ = activation.args();
            self.show_window(app);
        }

        for event in self.shortcuts.events() {
            match event {
                ShortcutEvent::Pressed(_) => self.toggle_window(app),
                ShortcutEvent::Rejected(_) => {
                    self.status = "系统拒绝了全局快捷键，请检查是否被占用".to_string();
                }
                _ => {}
            }
        }

        if self.tray.is_none() {
            match Tray::new(APP_ID, crate::ui::brand::icon()) {
                Ok(tray) => {
                    if let Some(waker) = &self.waker {
                        tray.wake_with(waker.clone());
                    }
                    tray.set_tooltip("ClipShelf · 剪贴板历史");
                    self.tray = Some(tray);
                }
                Err(err) => self.status = format!("托盘不可用：{err}"),
            }
        }

        if let Some(tray) = &self.tray {
            for event in tray.events() {
                match event {
                    TrayEvent::Clicked => self.show_window(app),
                    TrayEvent::ContextMenu { x, y } => self.open_tray_menu(app, x, y),
                    _ => {}
                }
            }
        }

        while let Ok(event) = self.events.try_recv() {
            match event {
                AppEvent::Clipboard {
                    content,
                    seq,
                    source_exe,
                    observed_at,
                } => {
                    // 空通知（剪贴板被短暂清空、或只有富文本）先忽略，
                    // 且不能消耗写回抑制，否则紧随其后的真实回显会被重复记录。
                    if self.paused
                        || self.resumed_at.is_some_and(|at| observed_at < at)
                        || content.is_empty()
                    {
                        continue;
                    }
                    if self.session.is_internal_write(seq, &content) {
                        continue;
                    }
                    match self.session.upsert(&content, source_exe) {
                        Ok(Reply::Upserted {
                            item,
                            is_new,
                            evicted,
                        }) => {
                            self.status = if is_new {
                                format!("新记录 #{}（{}）", item.id, content.label())
                            } else {
                                format!("#{} 更新为 {}×", item.id, item.copy_count)
                            };
                            if evicted > 0 {
                                self.status.push_str(&format!(" · 清理 {evicted} 条旧记录"));
                            }
                            self.dirty = true;
                        }
                        Ok(Reply::Error(err)) => self.status = format!("写入失败：{err}"),
                        Err(err) => self.status = format!("写入失败：{err}"),
                        _ => {}
                    }
                }
                AppEvent::ClipboardReadFailed(reason) => {
                    self.status = format!("复制读取失败：{reason}");
                }
                AppEvent::ListenerReady => {
                    if self.status.starts_with("监听") {
                        self.status = "监听中".to_string();
                    }
                }
                AppEvent::ListenerStopped(reason) => {
                    self.status = format!("监听已停止：{reason}");
                }
                AppEvent::Input(_) => {}
            }
        }

        // 固定窗口的双击粘贴不隐藏面板：按「已隐藏」计时，只等 50ms 让前台切换完成。
        let visible = app.is_window_visible(Window::MAIN) && !self.paste_keeps_open;
        if self.pending_paste.as_mut().is_some_and(|request| {
            request.due(visible, app.waker())
        })
            && let Some(request) = self.pending_paste.take()
        {
            self.paste_keeps_open = false;
            self.status = match request.send() {
                Ok(()) => "已发送粘贴请求".into(),
                Err(reason) => reason.into(),
            };
        }
        if self.dirty {
            self.refresh();
        }

        if self.hide_requested {
            self.hide_requested = false;
            self.dismiss_detail();
            self.cancel_capture();
            app.hide_window(Window::MAIN);
        }

        if std::mem::take(&mut self.show_main_pending) {
            self.show_window(app);
        }
        if std::mem::take(&mut self.quit_pending) {
            self.quitting = true;
            app.quit();
        }
    }
}

fn describe_shortcut_error(shortcut: Shortcut, err: &ShortcutError) -> String {
    match err {
        ShortcutError::Taken => format!("{shortcut} 已被其他程序占用"),
        ShortcutError::Unsupported => format!("系统不支持 {shortcut}"),
        ShortcutError::Unavailable(reason) => format!("快捷键不可用：{reason}"),
        _ => format!("注册 {shortcut} 失败：{err}"),
    }
}

/// 主题偏好：缺失或无法识别时跟随系统。
pub(crate) fn appearance_from_setting(value: Option<&str>) -> Appearance {
    match value {
        Some("light") => Appearance::Light,
        Some("dark") => Appearance::Dark,
        _ => Appearance::System,
    }
}

fn appearance_setting_value(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

fn appearance_label(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::System => "跟随系统",
        Appearance::Light => "浅色",
        Appearance::Dark => "深色",
    }
}

/// 窗口固定偏好：只有明确保存为 `1` 时才固定在最前。
pub(crate) fn always_on_top_from_setting(value: Option<&str>) -> bool {
    value == Some("1")
}

/// 把屏幕物理坐标换算成 CPUI 的逻辑坐标，并把菜单完整放进工作区。
fn tray_menu_position(cursor_x: i32, cursor_y: i32, menu_height: f32) -> (f32, f32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    let mut dpi = 96u32;
    let mut work = None;
    // SAFETY: `POINT` is a value, and the flags name the nearest monitor.
    let monitor = unsafe {
        MonitorFromPoint(POINT { x: cursor_x, y: cursor_y }, MONITOR_DEFAULTTONEAREST)
    };
    if !monitor.is_invalid() {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        // SAFETY: `info` is a live `MONITORINFO` of the size it says.
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            work = Some(info.rcWork);
        }
        let mut dpi_y = 96u32;
        // SAFETY: both pointers are live, and the type asks for the effective DPI.
        let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
    }
    let scale = (dpi as f32 / 96.0).max(0.5);
    let width = TRAY_MENU_SIZE.0 * scale;
    let height = menu_height * scale;
    let (mut x, mut y) = (cursor_x as f32, cursor_y as f32 - height);
    if let Some(work) = work {
        let (left, top) = (work.left as f32, work.top as f32);
        let (right, bottom) = (work.right as f32, work.bottom as f32);
        if x + width > right {
            x = right - width;
        }
        x = x.max(left);
        // 顶部任务栏下向上放不下时改为向下展开。
        if y < top {
            y = cursor_y as f32;
        }
        y = y.min(bottom - height).max(top);
    }
    (x / scale, y / scale)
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

#[cfg(test)]
mod tests {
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
            context.frame(&mut target, app).hide_window
        };

        assert!(!hides(app, true));
        assert!(!hides(app, false));
        app.apply_hide_on_blur(true);
        assert_eq!(
            app.session.setting(HIDE_ON_BLUR_SETTING).unwrap().as_deref(),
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
                        include_bytes!("../docs/brand/assets/export/icon-128.png").to_vec(),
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
                    assert!(bounds.x0 >= 0.0 && bounds.x1 <= 345.0, "{label}: {bounds:?}");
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
            assert_eq!(app.session.setting(TIMED_PAUSE_ENABLED_SETTING).unwrap().as_deref(), Some("0"));
            assert_eq!(app.session.setting(TIMED_PAUSE_MINUTES_SETTING).unwrap().as_deref(), Some("15"));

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
}
