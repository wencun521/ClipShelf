//! Win32 全局剪贴板监听与文本读写。
//!
//! 监听使用隐藏的 message-only 窗口 + `AddClipboardFormatListener`，
//! 不用定时轮询。读取优先 `CF_UNICODETEXT`；剪贴板里是文件列表
//! （`CF_HDROP`，资源管理器复制文件/文件夹）时转成路径文本记录。
//! 所有正文只在本进程内传递，不写日志。

use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{
    HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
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
            match read_clipboard() {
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

/// 读取剪贴板文本内容：优先 Unicode 文本；没有可用文本时把文件列表
/// （CF_HDROP）转成换行分隔的路径文本。监听线程的统一入口。
pub fn read_clipboard() -> Result<String, String> {
    let mut last_error = String::new();
    for attempt in 0..MAX_OPEN_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(RETRY_DELAY);
        }
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err()
                && IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err()
            {
                return Err("剪贴板中没有文本格式".into());
            }
            if OpenClipboard(None).is_err() {
                last_error = "OpenClipboard 被占用".into();
                continue;
            }
            let result = read_open_content();
            let _ = CloseClipboard();
            return result;
        }
    }
    Err(last_error)
}

/// 在已打开的剪贴板上读取文本内容。
unsafe fn read_open_content() -> Result<String, String> {
    if let Ok(text) = unsafe { read_open_clipboard() }
        && !text.is_empty()
    {
        return Ok(text);
    }
    if let Ok(handle) = unsafe { GetClipboardData(CF_HDROP.0 as u32) } {
        return unsafe { read_hdrop_data(handle) };
    }
    Ok(String::new())
}

/// 把文件列表（CF_HDROP）转成换行分隔的路径文本。解析失败返回空串，按无内容处理。
unsafe fn read_hdrop_data(handle: HANDLE) -> Result<String, String> {
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Ok(String::new());
    }
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return Err("GlobalLock 失败".into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer as *const u8, size) };
    let text = parse_hdrop(bytes).unwrap_or_default().join("\r\n");
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(text)
}

/// `DROPFILES` 结构：4 字节偏移 + 8 字节 POINT + 4 字节宽字符标记，共 16 字节。
#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt: POINT,
    f_wide: i32,
}

/// 解析 `DROPFILES` 内存块，返回文件路径列表；异常数据返回 `None`。
/// 列表以双空终止符结束，支持宽字符（资源管理器）与 ANSI 编码。
fn parse_hdrop(bytes: &[u8]) -> Option<Vec<String>> {
    const HEADER: usize = std::mem::size_of::<DropFiles>();
    if bytes.len() < HEADER {
        return None;
    }
    let p_files = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let f_wide = i32::from_le_bytes(bytes[HEADER - 4..HEADER].try_into().ok()?);
    if p_files < HEADER || p_files > bytes.len() {
        return None;
    }
    let list = &bytes[p_files..];
    // 部分应用写 UTF-16 路径却不设 f_wide，标记不可靠时按字节特征判断。
    let wide = f_wide != 0 || sniff_wide(list);
    let mut paths = Vec::new();
    if wide {
        let mut current: Vec<u16> = Vec::new();
        for chunk in list.chunks_exact(2) {
            let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
            if unit == 0 {
                // 双空终止符：连续两个 0 表示列表结束。
                if current.is_empty() {
                    break;
                }
                paths.push(String::from_utf16_lossy(&current));
                current.clear();
            } else {
                current.push(unit);
            }
        }
    } else {
        let mut current: Vec<u8> = Vec::new();
        for &byte in list {
            if byte == 0 {
                if current.is_empty() {
                    break;
                }
                paths.push(String::from_utf8_lossy(&current).into_owned());
                current.clear();
            } else {
                current.push(byte);
            }
        }
    }
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

/// UTF-16 编码的 ASCII 字符高位字节为 0。前 8 对字节高位全 0 且低位有非 0
/// 时判定为 UTF-16；真正的 ANSI 路径（含 GBK 中文）高位字节不会全 0。
fn sniff_wide(list: &[u8]) -> bool {
    let mut pairs = 0;
    let mut nonzero_low = false;
    for pair in list.chunks_exact(2).take(8) {
        if pair[1] != 0 {
            return false;
        }
        if pair[0] != 0 {
            nonzero_low = true;
        }
        pairs += 1;
    }
    pairs > 0 && nonzero_low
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造 DROPFILES 内存块：16 字节头 + 双空终止的路径列表。
    fn hdrop_bytes(paths: &[&str], wide: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 16];
        bytes[0..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[12..16].copy_from_slice(&(wide as i32).to_le_bytes());
        for path in paths {
            if wide {
                for unit in path.encode_utf16() {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                bytes.extend_from_slice(&[0, 0]);
            } else {
                bytes.extend_from_slice(path.as_bytes());
                bytes.push(0);
            }
        }
        bytes.push(0);
        if wide {
            bytes.push(0);
        }
        bytes
    }

    const HEADER_SIZE: usize = std::mem::size_of::<DropFiles>();

    #[test]
    fn hdrop_paths_become_text_lines() {
        let single = parse_hdrop(&hdrop_bytes(&[r"F:\备份\新建文件夹"], true)).unwrap();
        assert_eq!(single, vec![r"F:\备份\新建文件夹"]);

        let multi = parse_hdrop(&hdrop_bytes(&[r"C:\a.txt", r"D:\报告.docx"], true)).unwrap();
        assert_eq!(multi, vec![r"C:\a.txt", r"D:\报告.docx"]);

        let ansi = parse_hdrop(&hdrop_bytes(&[r"C:\folder"], false)).unwrap();
        assert_eq!(ansi, vec![r"C:\folder"]);
    }

    #[test]
    fn wide_data_without_flag_is_detected() {
        // 部分应用写 UTF-16 路径却不设 f_wide，此时按字节特征仍应解析出
        // 完整路径，而不是把宽字节拆成单字符（界面表现为字距异常和乱码）。
        let mut bytes = hdrop_bytes(&[r"F:\code\vibecoding\剪切板\target"], true);
        bytes[12..16].copy_from_slice(&0i32.to_le_bytes());
        assert_eq!(
            parse_hdrop(&bytes),
            Some(vec![r"F:\code\vibecoding\剪切板\target".to_string()])
        );
        // 真正的 ANSI 路径不受探测影响。
        let ansi = hdrop_bytes(&[r"C:\folder"], false);
        assert_eq!(parse_hdrop(&ansi), Some(vec![r"C:\folder".to_string()]));
    }

    #[test]
    fn malformed_hdrop_is_rejected() {
        assert_eq!(parse_hdrop(&[]), None);
        // 空路径列表没有可记录内容。
        assert_eq!(parse_hdrop(&hdrop_bytes(&[], true)), None);
        // 不足一个头部。
        assert_eq!(parse_hdrop(&vec![0u8; HEADER_SIZE - 1]), None);
        // p_files 指向头部内或越过末尾。
        let mut bad = hdrop_bytes(&[r"C:\x"], true);
        bad[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_hdrop(&bad), None);
        let out_of_range = bad.len() as u32 + 1;
        bad[0..4].copy_from_slice(&out_of_range.to_le_bytes());
        assert_eq!(parse_hdrop(&bad), None);
    }
}
