//! CPUI 应用：历史窗口、托盘、全局快捷键、单实例，以及剪贴板事件汇入。

use std::sync::mpsc::Receiver;

use cpui::{App, AppControl, Bitmap, Shortcut, Ui, Waker, Window};
use cpui_desktop::{
    Event as ShortcutEvent, GlobalShortcuts, SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu,
};

use crate::domain::HistoryItem;
use crate::event::AppEvent;
use crate::infrastructure::database::Reply;
use crate::infrastructure::windows::clipboard;
use crate::session::Session;

pub const APP_ID: &str = "com.local.clipboard-history";

/// 窗口内的用户操作，先收集再执行，避免在列表闭包里可变借用整个应用状态。
pub(crate) enum Action {
    Copy(i64),
    Pin(i64, bool),
    Delete(i64),
    Clear,
}

pub struct HistoryApp {
    pub(crate) session: Session,
    events: Receiver<AppEvent>,
    instance: SingleInstance,
    shortcuts: GlobalShortcuts,
    pub(crate) shortcut: Shortcut,
    tray: Option<Tray>,
    waker: Option<Waker>,
    pub(crate) query: String,
    pub(crate) items: Vec<HistoryItem>,
    pub(crate) selected: usize,
    pub(crate) status: String,
    pub(crate) paused: bool,
    pub(crate) confirm_clear: bool,
    dirty: bool,
    hide_requested: bool,
    quitting: bool,
}

pub struct Setup {
    pub session: Session,
    pub events: Receiver<AppEvent>,
    pub instance: SingleInstance,
    pub shortcuts: GlobalShortcuts,
    pub shortcut: Shortcut,
    pub shortcut_error: Option<String>,
}

impl HistoryApp {
    pub fn new(setup: Setup) -> Self {
        let status = match &setup.shortcut_error {
            Some(err) => format!("全局快捷键注册失败：{err}"),
            None => "监听中 · Enter 复制 · Esc 隐藏".to_string(),
        };
        Self {
            session: setup.session,
            events: setup.events,
            instance: setup.instance,
            shortcuts: setup.shortcuts,
            shortcut: setup.shortcut,
            tray: None,
            waker: None,
            query: String::new(),
            items: Vec::new(),
            selected: 0,
            status,
            paused: false,
            confirm_clear: false,
            dirty: true,
            hide_requested: false,
            quitting: false,
        }
    }

    /// 从存储线程重新取一页记录；查询为空时按时间倒序。
    pub fn refresh(&mut self) {
        let reply = if self.query.trim().is_empty() {
            self.session.list(200)
        } else {
            self.session.search(self.query.trim(), 200)
        };
        match reply {
            Ok(items) => {
                self.items = items;
                if self.selected >= self.items.len() {
                    self.selected = self.items.len().saturating_sub(1);
                }
            }
            Err(err) => self.status = format!("读取失败：{err}"),
        }
        self.dirty = false;
    }

    pub(crate) fn perform(&mut self, action: Action) {
        match action {
            Action::Copy(id) => {
                let Some(item) = self.items.iter().find(|item| item.id == id) else {
                    return;
                };
                self.status = match self.session.write_back(&item.content) {
                    Ok(()) => "已写回剪贴板".to_string(),
                    Err(err) => format!("写回失败：{err}"),
                };
            }
            Action::Pin(id, pinned) => match self.session.set_pinned(id, pinned) {
                Ok(_) => {
                    self.status = if pinned { "已置顶" } else { "已取消置顶" }.to_string();
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::Delete(id) => match self.session.delete(id) {
                Ok(affected) => {
                    self.status = if affected > 0 {
                        "已删除".to_string()
                    } else {
                        "记录不存在".to_string()
                    };
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
            Action::Clear => match self.session.clear(false) {
                Ok(affected) => {
                    self.status = format!("已清空 {affected} 条非置顶记录");
                    self.refresh();
                }
                Err(err) => self.status = err,
            },
        }
    }

    pub(crate) fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.status = if self.paused {
            "已暂停记录".to_string()
        } else {
            "已恢复记录".to_string()
        };
        self.sync_tray();
    }

    fn sync_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.set_menu(&self.menu());
        }
    }

    fn menu(&self) -> TrayMenu {
        TrayMenu::new()
            .item(TrayItem::new("open", "打开历史"))
            .item(
                TrayItem::new("pause", if self.paused { "恢复记录" } else { "暂停记录" })
                    .checked(self.paused),
            )
            .separator()
            .item(TrayItem::new("quit", "退出"))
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
        app.show_window(Window::MAIN);
        app.focus_window(Window::MAIN);
    }

    fn toggle_window(&mut self, app: &mut AppControl<'_>) {
        if app.is_window_visible(Window::MAIN) {
            app.hide_window(Window::MAIN);
        } else {
            self.show_window(app);
        }
    }
}

impl App for HistoryApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.history(ui);
    }

    /// 关闭按钮收进托盘，不结束进程；真正退出由托盘菜单发起。
    fn close_requested(&mut self, _window: Window) -> bool {
        if self.quitting {
            return true;
        }
        self.hide_requested = true;
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        false
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.waker.is_none() {
            self.wire_sources(app);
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
            match Tray::new(APP_ID, &icon()) {
                Ok(tray) => {
                    if let Some(waker) = &self.waker {
                        tray.wake_with(waker.clone());
                    }
                    tray.set_tooltip("剪贴板历史");
                    tray.set_menu(&self.menu());
                    self.tray = Some(tray);
                }
                Err(err) => self.status = format!("托盘不可用：{err}"),
            }
        }

        let mut quit = false;
        if let Some(tray) = &self.tray {
            for event in tray.events() {
                match event {
                    TrayEvent::Clicked => self.show_window(app),
                    TrayEvent::Menu(id) if id == "quit" => quit = true,
                    TrayEvent::Menu(id) if id == "pause" => self.toggle_pause(),
                    TrayEvent::Menu(id) if id == "open" => self.show_window(app),
                    TrayEvent::Menu(_) => self.show_window(app),
                    _ => {}
                }
            }
        }
        if quit {
            self.quitting = true;
            app.quit();
            return;
        }

        while let Ok(event) = self.events.try_recv() {
            match event {
                AppEvent::Clipboard { text, seq } => {
                    if self.session.is_internal_write(seq, &text) {
                        continue;
                    }
                    if self.paused || text.is_empty() {
                        continue;
                    }
                    match self.session.upsert(&text) {
                        Ok(Reply::Upserted {
                            item,
                            is_new,
                            evicted,
                        }) => {
                            self.status = if is_new {
                                format!("新记录 #{}", item.id)
                            } else {
                                format!("#{} 更新为 {}×", item.id, item.copy_count)
                            };
                            if evicted > 0 {
                                self.status.push_str(&format!(" · 清理 {evicted} 条旧记录"));
                            }
                            self.dirty = true;
                        }
                        Ok(Reply::Error(err)) => self.status = format!("写入失败：{err}"),
                        _ => {}
                    }
                }
                AppEvent::ClipboardReadFailed(reason) => {
                    self.status = format!("复制读取失败：{reason}");
                }
                AppEvent::ListenerReady => {
                    if self.status.starts_with("监听") {
                        self.status = "监听中 · Enter 复制 · Esc 隐藏".to_string();
                    }
                }
                AppEvent::ListenerStopped(reason) => {
                    self.status = format!("监听已停止：{reason}");
                }
                AppEvent::Input(_) => {}
            }
        }

        if self.dirty {
            self.refresh();
        }

        if self.hide_requested {
            self.hide_requested = false;
            app.hide_window(Window::MAIN);
        }
    }
}

/// 托盘图标：蓝底圆角矩形 + 白色纸夹，64 × 64。
fn icon() -> Bitmap {
    const SIZE: usize = 64;
    let mut rgba = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let board = rounded(px, py, 10.0, 10.0, 54.0, 54.0, 10.0);
            let tab = rounded(px, py, 24.0, 4.0, 40.0, 18.0, 5.0);
            let line = if (24.0..=40.0).contains(&px)
                && [26.0, 34.0, 42.0].iter().any(|ly| (py - ly).abs() < 2.0)
            {
                1.0
            } else {
                0.0
            };
            let white = tab.max(line).max(0.0) * board;
            rgba.extend([
                mix(37, 255, white),
                mix(99, 255, white),
                mix(235, 255, white),
                (board * 255.0) as u8,
            ]);
        }
    }
    Bitmap::from_rgba(SIZE as u32, SIZE as u32, rgba).expect("64 × 64 像素")
}

fn mix(base: u8, target: u8, t: f64) -> u8 {
    (f64::from(base) + (f64::from(target) - f64::from(base)) * t.clamp(0.0, 1.0)) as u8
}

/// 圆角矩形的覆盖率，边缘一像素抗锯齿。
fn rounded(x: f64, y: f64, x0: f64, y0: f64, x1: f64, y1: f64, radius: f64) -> f64 {
    let cx = (x0 + x1) / 2.0;
    let cy = (y0 + y1) / 2.0;
    let qx = (x - cx).abs() - ((x1 - x0) / 2.0 - radius);
    let qy = (y - cy).abs() - ((y1 - y0) / 2.0 - radius);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let distance = outside + qx.max(qy).min(0.0) - radius;
    (0.5 - distance).clamp(0.0, 1.0)
}
