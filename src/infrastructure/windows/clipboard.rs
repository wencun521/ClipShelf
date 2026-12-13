//! Win32 全局剪贴板监听与文本读写。
//!
//! 监听使用隐藏的 message-only 窗口 + `AddClipboardFormatListener`，
//! 不用定时轮询。所有正文只在本进程内传递，不写日志。

use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    PostQuitMessage, RegisterClassW, TranslateMessage, WM_CLIPBOARDUPDATE, WM_DESTROY, WNDCLASSW,
};
use windows::core::w;

use crate::event::{AppEvent, EventSender};

static SENDER: OnceLock<Mutex<EventSender>> = OnceLock::new();
static WAKER: OnceLock<cpui::Waker> = OnceLock::new();

/// 图形界面在事件循环里设置；控制台模式和自检不设置。
pub fn set_waker(waker: cpui::Waker) {
    let _ = WAKER.set(waker);
}

const MAX_OPEN_ATTEMPTS: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(20);

/// 在独立线程中启动监听。注册失败会通过 `ListenerStopped` 事件报告。
pub fn spawn(sender: EventSender) -> JoinHandle<()> {
    let _ = SENDER.set(Mutex::new(sender));
    thread::Builder::new()
        .name("clipboard-listener".into())
        .spawn(|| unsafe {
            if let Err(err) = run_message_loop() {
                notify(AppEvent::ListenerStopped(err));
            }
        })
        .expect("无法创建剪贴板监听线程")
}

unsafe fn run_message_loop() -> Result<(), String> {
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;

    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(hinstance.0),
        lpszClassName: w!("ClipboardHistoryListener"),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return Err("RegisterClassW 失败".into());
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("ClipboardHistoryListener"),
            w!("ClipboardHistoryListener"),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(HINSTANCE(hinstance.0)),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    unsafe { AddClipboardFormatListener(hwnd) }.map_err(|e| format!("AddClipboardFormatListener: {e}"))?;
    notify(AppEvent::ListenerReady);

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn notify(event: AppEvent) {
    if let Some(sender) = SENDER.get() {
        if let Ok(sender) = sender.lock() {
            let _ = sender.send(event);
        }
    }
    if let Some(waker) = WAKER.get() {
        waker.wake();
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            let seq = unsafe { GetClipboardSequenceNumber() };
            match read_text() {
                Ok(text) => notify(AppEvent::Clipboard { text, seq }),
                // 只报告诊断信息，不含正文。
                Err(reason) => notify(AppEvent::ClipboardReadFailed(reason)),
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 读取剪贴板 Unicode 文本。剪贴板可能被短暂占用，做有限次重试。
pub fn read_text() -> Result<String, String> {
    let mut last_error = String::new();
    for attempt in 0..MAX_OPEN_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(RETRY_DELAY);
        }
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
                return Err("剪贴板中没有文本格式".into());
            }
            if OpenClipboard(None).is_err() {
                last_error = "OpenClipboard 被占用".into();
                continue;
            }
            let result = read_open_clipboard();
            let _ = CloseClipboard();
            return result;
        }
    }
    Err(last_error)
}

unsafe fn read_open_clipboard() -> Result<String, String> {
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }
        .map_err(|e| format!("GetClipboardData: {e}"))?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Ok(String::new());
    }
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return Err("GlobalLock 失败".into());
    }
    let units = unsafe { std::slice::from_raw_parts(pointer as *const u16, size / 2) };
    let text = String::from_utf16_lossy(
        units
            .iter()
            .copied()
            .take_while(|unit| *unit != 0)
            .collect::<Vec<u16>>()
            .as_slice(),
    );
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(text)
}

/// 将完整原始文本写回系统剪贴板，返回写入后的剪贴板序列号。
pub fn write_text(text: &str) -> Result<u32, String> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let byte_len = units.len() * std::mem::size_of::<u16>();

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|e| format!("GlobalAlloc: {e}"))?;
        let pointer = GlobalLock(hmem);
        if pointer.is_null() {
            let _ = windows::Win32::Foundation::GlobalFree(Some(hmem));
            return Err("GlobalLock 失败".into());
        }
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, pointer as *mut u8, byte_len);
        let _ = GlobalUnlock(hmem);

        if let Err(err) = OpenClipboard(None) {
            let _ = windows::Win32::Foundation::GlobalFree(Some(hmem));
            return Err(format!("OpenClipboard: {err}"));
        }
        let result = (|| -> Result<u32, String> {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            // 成功后所有权转移给系统，不能再释放 hmem。
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0)))
                .map_err(|e| format!("SetClipboardData: {e}"))?;
            // Windows 可能在关闭剪贴板时才更新序列号。
            Ok(GetClipboardSequenceNumber())
        })();
        let _ = CloseClipboard();
        if result.is_err() {
            let _ = windows::Win32::Foundation::GlobalFree(Some(hmem));
        }
        // 关闭时序列号可能再次变化，在实际粘贴前统一复核正文。
        result
    }
}
