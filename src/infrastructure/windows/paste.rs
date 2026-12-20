//! 用户请求粘贴时向呼出前的窗口发送一次粘贴。目标失效时保留剪贴板供手动粘贴。
use cpui::Waker;
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_V,
};

pub(crate) enum ShortcutState {
    Held,
    Released,
    FocusLost,
}

pub(crate) fn keyboard_shortcut_state() -> ShortcutState {
    let mut process = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process));
        if process != std::process::id() {
            ShortcutState::FocusLost
        } else if GetAsyncKeyState(VK_SHIFT.0.into()) < 0
            || GetAsyncKeyState(VK_RETURN.0.into()) < 0
        {
            ShortcutState::Held
        } else {
            ShortcutState::Released
        }
    }
}
use windows::Win32::UI::WindowsAndMessaging::{
    GUI_CARETBLINKING, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Target {
    window: HWND,
    focus: HWND,
    process: u32,
    thread: u32,
}

impl Target {
    pub fn capture() -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            let mut process = 0;
            let thread = GetWindowThreadProcessId(window, Some(&mut process));
            if thread == 0 || process == std::process::id() {
                return None;
            }
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(thread, &mut info).ok()?;
            if info.hwndActive != window
                || info.hwndFocus.0.is_null()
                || info.flags.0 & !GUI_CARETBLINKING.0 != 0
            {
                return None;
            }
            Some(Self {
                window,
                focus: info.hwndFocus,
                process,
                thread,
            })
        }
    }

    fn ready(self, active: Option<Self>, expected: u32, current: u32) -> bool {
        active == Some(self) && expected != 0 && expected == current
    }

    pub fn begin(
        self,
        sequence: u32,
        text: Option<String>,
        waker: Waker,
    ) -> Result<PendingPaste, &'static str> {
        unsafe {
            let mut process = 0;
            let thread = GetWindowThreadProcessId(self.window, Some(&mut process));
            let mut owner = 0;
            let panel = GetForegroundWindow();
            GetWindowThreadProcessId(panel, Some(&mut owner));
            if (owner != std::process::id() && panel != self.window)
                || process != self.process
                || thread != self.thread
                || !IsWindowVisible(self.window).as_bool()
                || IsIconic(self.window).as_bool()
            {
                return Err("目标窗口已变化");
            }
            if panel != self.window {
                let _ = SetForegroundWindow(self.window);
            }
        }
        let pending = PendingPaste {
            target: self,
            sequence,
            text,
            started: Instant::now(),
            hidden_at: None,
            wake_at: None,
        };
        waker.wake();
        Ok(pending)
    }
}

// CPUI 在本帧结束时才隐藏面板。延迟唤醒主循环，不能在 ui() 中阻塞等待。
pub struct PendingPaste {
    target: Target,
    sequence: u32,
    /// 写回的是文本/文件路径时用于复核；图片只有序列号可依赖。
    text: Option<String>,
    started: Instant,
    hidden_at: Option<Instant>,
    wake_at: Option<Instant>,
}

impl PendingPaste {
    pub fn due(&mut self, visible: bool, waker: Waker) -> bool {
        if self.started.elapsed() >= Duration::from_millis(500) {
            return true;
        }
        let now = Instant::now();
        if visible {
            self.hidden_at = None;
        } else if now.duration_since(*self.hidden_at.get_or_insert(now))
            >= Duration::from_millis(50)
        {
            return true;
        }
        if self.wake_at.is_some_and(|deadline| deadline > now) {
            return false;
        }
        let wait = match self.hidden_at {
            Some(hidden) => Duration::from_millis(50).saturating_sub(now.duration_since(hidden)),
            None => Duration::from_millis(10),
        };
        self.wake_at = Some(now + wait);
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            waker.wake();
        });
        false
    }

    pub fn send(self) -> Result<(), &'static str> {
        unsafe {
            if self.started.elapsed() >= Duration::from_millis(500) {
                return Err("粘贴已超时");
            }
            let current = GetClipboardSequenceNumber();
            // 某些程序会给剪贴板追加格式。序列号改变时用原文复核；图片只认序列号。
            if current != self.sequence {
                let unchanged =
                    self.text.as_deref() == super::clipboard::read_text().ok().as_deref();
                if !unchanged {
                    return Err("剪贴板已变化");
                }
            }
            let keys = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_V];
            if keys.iter().any(|key| GetAsyncKeyState(key.0.into()) < 0) {
                return Err("请先松开快捷键");
            }
            if !self
                .target
                .ready(Target::capture(), current, GetClipboardSequenceNumber())
            {
                return Err("焦点或剪贴板已变化");
            }
            let events = paste_keys();
            if SendInput(&events, size_of::<INPUT>() as i32) != events.len() as u32 {
                return Err("系统未接受粘贴按键");
            }
            Ok(())
        }
    }
}

fn paste_keys() -> [INPUT; 4] {
    let key = |code: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    };
    [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_original_focus_and_clipboard() {
        let target = Target {
            window: HWND(1 as _),
            focus: HWND(2 as _),
            process: 3,
            thread: 4,
        };
        assert!(target.ready(Some(target), 10, 10));
        assert!(!target.ready(None, 10, 10));
        assert!(!target.ready(
            Some(Target {
                focus: HWND(5 as _),
                ..target
            }),
            10,
            10
        ));
        assert!(!target.ready(
            Some(Target {
                process: 6,
                ..target
            }),
            10,
            10
        ));
        assert!(!target.ready(Some(target), 10, 11));
        assert!(!target.ready(Some(target), 0, 0));
    }

    #[test]
    fn one_ctrl_v_with_balanced_key_releases() {
        let keys = paste_keys().map(|event| {
            assert_eq!(event.r#type, INPUT_KEYBOARD);
            let key = unsafe { event.Anonymous.ki };
            (key.wVk, key.dwFlags == KEYEVENTF_KEYUP)
        });
        assert_eq!(
            keys,
            [
                (VK_CONTROL, false),
                (VK_V, false),
                (VK_V, true),
                (VK_CONTROL, true)
            ]
        );
    }
}
