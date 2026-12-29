//! Win32 全局剪贴板监听与读写。
//!
//! 监听使用隐藏的 message-only 窗口 + `AddClipboardFormatListener`，不用定时轮询。
//! 读取在 `OpenClipboard` 锁内仅基于 `GlobalLock` 原始切片做最小化提取并立即释放系统剪贴板锁，
//! PNG 编码与缩略图降采样均在锁外完成，既消除中间大块 `Vec` 拷贝，也不阻塞外部截图/复制应用。

use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostQuitMessage, RegisterClassW, TranslateMessage,
    WM_CLIPBOARDUPDATE, WM_DESTROY, WNDCLASSW,
};
use windows::core::{PWSTR, w};

use crate::domain::ClipboardCapture;
use crate::domain::service::files_content;
use crate::event::{AppEvent, EventSender};
use crate::infrastructure::database::MAX_TEXT_BYTES;
use crate::infrastructure::image::prepare_from_rgba;

static SENDER: OnceLock<Mutex<EventSender>> = OnceLock::new();
static WAKER: OnceLock<cpui::Waker> = OnceLock::new();
/// `PNG` 是注册剪贴板格式，第一次使用时注册并缓存编号。
static PNG_FORMAT: OnceLock<u32> = OnceLock::new();

/// 图形界面在事件循环里设置；控制台模式和自检不设置。
pub fn set_waker(waker: cpui::Waker) {
    let _ = WAKER.set(waker);
}

const MAX_OPEN_ATTEMPTS: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(20);
/// 单张图片允许的最大像素数，超出后不记录，避免异常数据撑爆数据库。
const MAX_IMAGE_PIXELS: u64 = 64_000_000;

/// 持有剪贴板锁期间提取出的最小原始载荷；锁外再做重型编码。
enum RawClipboard {
    Empty,
    Files(Vec<String>),
    Png(Vec<u8>),
    Dib {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Text(String),
}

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
    let hinstance =
        unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;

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

    unsafe { AddClipboardFormatListener(hwnd) }
        .map_err(|e| format!("AddClipboardFormatListener: {e}"))?;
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
    if let Some(sender) = SENDER.get()
        && let Ok(sender) = sender.lock()
    {
        let _ = sender.send(event);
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
            match read_clipboard() {
                Ok(Some(event)) => notify(event),
                Ok(None) => {}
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

/// 直接在 `GlobalLock` 拿到的 UTF-16 切片上定位空终止符并单次编码为 UTF-8，零 `Vec<u16>` 中间拷贝。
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
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());

    // 每个 UTF-16 码元至少对应 1 字节 UTF-8；超出上限时直接解锁拦截，避免分配上百 MB 字符串。
    if end > MAX_TEXT_BYTES {
        let _ = unsafe { GlobalUnlock(hglobal) };
        return Err(format!(
            "文本超过 {} MB 上限，已跳过记录",
            MAX_TEXT_BYTES / (1024 * 1024)
        ));
    }
    let text = String::from_utf16_lossy(&units[..end]);
    let _ = unsafe { GlobalUnlock(hglobal) };
    if text.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "文本超过 {} MB 上限，已跳过记录",
            MAX_TEXT_BYTES / (1024 * 1024)
        ));
    }
    Ok(text)
}

/// 在同一次打开剪贴板期间快速采集原始数据、所有者和序列号；重型 PNG 编码在 `CloseClipboard` 后执行。
fn read_clipboard() -> Result<Option<AppEvent>, String> {
    let observed_at = Instant::now();
    let notification_seq = unsafe { GetClipboardSequenceNumber() };
    let foreground_pid =
        window_pid(unsafe { GetForegroundWindow() }).filter(|pid| *pid != std::process::id());
    for attempt in 0..MAX_OPEN_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(RETRY_DELAY);
        }
        let last = attempt + 1 == MAX_OPEN_ATTEMPTS;
        let (raw, seq, owner_pid, foreground_matches) = unsafe {
            if !has_recordable_format() {
                if last {
                    return Ok(None);
                }
                continue;
            }
            if OpenClipboard(None).is_err() {
                if last {
                    return Err("OpenClipboard 被占用".into());
                }
                continue;
            }
            let owner_pid = GetClipboardOwner().ok().and_then(window_pid);
            let foreground_matches =
                notification_seq != 0 && GetClipboardSequenceNumber() == notification_seq;
            let raw = read_open_raw();
            let seq = GetClipboardSequenceNumber();
            let _ = CloseClipboard();
            (raw?, seq, owner_pid, foreground_matches)
        };

        let content = finalize_capture(raw)?;
        if !content.is_empty() {
            let source_exe = owner_pid
                .or(foreground_pid.filter(|_| foreground_matches))
                .and_then(process_exe);
            return Ok(Some(AppEvent::Clipboard {
                content,
                seq,
                source_exe,
                observed_at,
            }));
        }
    }
    Ok(None)
}

/// 在释放系统剪贴板锁之后执行 PNG 编码与缩略图生成。
fn finalize_capture(raw: RawClipboard) -> Result<ClipboardCapture, String> {
    match raw {
        RawClipboard::Empty => Ok(ClipboardCapture::Text(String::new())),
        RawClipboard::Files(paths) => Ok(ClipboardCapture::Files(paths)),
        RawClipboard::Png(png) => Ok(ClipboardCapture::Image(png)),
        RawClipboard::Dib {
            width,
            height,
            rgba,
        } => {
            let prepared = prepare_from_rgba(&rgba, width, height)
                .map_err(|e| format!("图片转 PNG 失败：{e}"))?;
            // rgba 在离开此作用域时立即释放，不会与后续入库内存叠加。
            Ok(ClipboardCapture::PreparedImage {
                png: prepared.png,
                thumbnail: prepared.thumbnail,
                width: prepared.width,
                height: prepared.height,
            })
        }
        RawClipboard::Text(text) => Ok(ClipboardCapture::Text(text)),
    }
}

fn window_pid(window: HWND) -> Option<u32> {
    if window.is_invalid() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

fn process_exe(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    let result = unsafe {
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result
    };
    result.ok()?;
    (len != 0).then(|| String::from_utf16_lossy(&path[..len as usize]))
}

fn has_recordable_format() -> bool {
    let available = |format: u32| unsafe { IsClipboardFormatAvailable(format).is_ok() };
    available(CF_HDROP.0 as u32)
        || available(CF_UNICODETEXT.0 as u32)
        || available(CF_DIB.0 as u32)
        || png_format().is_some_and(available)
}

/// 在已打开的剪贴板上基于 `GlobalLock` 切片直接读取：文件列表 > 图片 > 文本。
unsafe fn read_open_raw() -> Result<RawClipboard, String> {
    if let Ok(handle) = unsafe { GetClipboardData(CF_HDROP.0 as u32) }
        && let Ok(paths) =
            unsafe { with_global_bytes(handle, |bytes| Ok(parse_hdrop(bytes).unwrap_or_default())) }
        && !paths.is_empty()
    {
        return Ok(RawClipboard::Files(paths));
    }

    if let Some(format) = png_format()
        && let Ok(handle) = unsafe { GetClipboardData(format) }
        && let Ok(bytes) = unsafe { with_global_bytes(handle, |slice| Ok(slice.to_vec())) }
        && !bytes.is_empty()
    {
        return Ok(RawClipboard::Png(bytes));
    }

    if let Ok(handle) = unsafe { GetClipboardData(CF_DIB.0 as u32) } {
        match unsafe { with_global_bytes(handle, dib_to_rgba) } {
            Ok((width, height, rgba)) => {
                return Ok(RawClipboard::Dib {
                    width,
                    height,
                    rgba,
                });
            }
            Err(err) if err == "图片过大" || err == "位图过大" => return Err(err),
            Err(_) => {}
        }
    }

    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.is_ok() {
        let text = unsafe { read_open_clipboard() }?;
        if !text.is_empty() {
            return Ok(RawClipboard::Text(text));
        }
    }
    Ok(RawClipboard::Empty)
}

/// 在 `GlobalLock` 锁定的系统共享内存切片上直接执行解析闭包，避免整块 `to_vec()` 中间拷贝。
unsafe fn with_global_bytes<T>(
    handle: HANDLE,
    f: impl FnOnce(&[u8]) -> Result<T, String>,
) -> Result<T, String> {
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return f(&[]);
    }
    let pointer = unsafe { GlobalLock(hglobal) };
    if pointer.is_null() {
        return Err("GlobalLock 失败".into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(pointer as *const u8, size) };
    let result = f(bytes);
    let _ = unsafe { GlobalUnlock(hglobal) };
    result
}

/// `DROPFILES` 结构：4 字节偏移 + 8 字节 POINT + fNC + 宽字符标记，共 20 字节。
#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt: POINT,
    f_nc: i32,
    f_wide: i32,
}

/// 解析 `DROPFILES` 内存块，返回文件路径列表；异常数据返回 `None`。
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
    let wide = f_wide != 0 || sniff_wide(list);
    let mut paths = Vec::new();
    if wide {
        let mut current: Vec<u16> = Vec::new();
        for chunk in list.chunks_exact(2) {
            let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
            if unit == 0 {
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
    if paths.is_empty() { None } else { Some(paths) }
}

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

/// 将 `CF_DIB` 位图直接从锁定切片解析成 8 位 RGBA（自上而下）。
fn dib_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    const HEADER: usize = 40;
    if bytes.len() < HEADER {
        return Err("位图数据不完整".into());
    }
    let header_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let width = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let bit_count = u16::from_le_bytes(bytes[14..16].try_into().unwrap());
    let compression = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let colors_used = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;

    if header_size < HEADER || header_size > bytes.len() {
        return Err("位图头大小异常".into());
    }
    let supported_compression = compression == 0 || (compression == 3 && bit_count == 32);
    if !supported_compression {
        return Err(format!("暂不支持的位图压缩方式：{compression}"));
    }
    if !matches!(bit_count, 8 | 24 | 32) {
        return Err(format!("暂不支持的位图色深：{bit_count}"));
    }
    if width <= 0 || height == 0 {
        return Err("位图尺寸无效".into());
    }
    let width = width as u32;
    let bottom_up = height > 0;
    let height = height.unsigned_abs();
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err("图片过大".into());
    }

    let palette_len = if bit_count <= 8 {
        let entries = if colors_used == 0 {
            256
        } else {
            colors_used.min(256)
        };
        entries * 4
    } else {
        0
    };
    let palette_offset = header_size;
    let pixels_offset = palette_offset + palette_len;
    let stride = match bit_count {
        8 => (width as usize).div_ceil(4) * 4,
        24 => (width as usize * 3).div_ceil(4) * 4,
        _ => width as usize * 4,
    };
    let needed = pixels_offset
        .checked_add(stride.checked_mul(height as usize).ok_or("位图过大")?)
        .ok_or("位图过大")?;
    if needed > bytes.len() {
        return Err("位图数据不完整".into());
    }
    let palette = &bytes[palette_offset..pixels_offset];

    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let mut any_nonzero_alpha = false;
    for y in 0..height as usize {
        let source_y = if bottom_up {
            height as usize - 1 - y
        } else {
            y
        };
        let row = pixels_offset + source_y * stride;
        for x in 0..width as usize {
            let target = (y * width as usize + x) * 4;
            match bit_count {
                8 => {
                    let index = bytes[row + x] as usize;
                    let palette_at = index * 4;
                    if palette_at + 3 < palette.len() {
                        rgba[target] = palette[palette_at + 2];
                        rgba[target + 1] = palette[palette_at + 1];
                        rgba[target + 2] = palette[palette_at];
                        rgba[target + 3] = palette[palette_at + 3];
                    }
                }
                24 => {
                    let at = row + x * 3;
                    rgba[target] = bytes[at + 2];
                    rgba[target + 1] = bytes[at + 1];
                    rgba[target + 2] = bytes[at];
                    rgba[target + 3] = 255;
                }
                _ => {
                    let at = row + x * 4;
                    let a = bytes[at + 3];
                    rgba[target] = bytes[at + 2];
                    rgba[target + 1] = bytes[at + 1];
                    rgba[target + 2] = bytes[at];
                    rgba[target + 3] = a;
                    any_nonzero_alpha |= a != 0;
                }
            }
        }
    }
    // 很多程序写 32 位 BI_RGB 时不填 alpha，全 0 时按不透明处理。
    if bit_count == 32 && !any_nonzero_alpha {
        rgba.iter_mut()
            .skip(3)
            .step_by(4)
            .for_each(|alpha| *alpha = 255);
    }
    Ok((width, height, rgba))
}

/// 把 RGBA 像素打包成 32 位 BI_RGB 的 `CF_DIB`（自下而上、BGRA）。
fn rgba_to_dib(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut out = vec![0u8; 40 + stride * height as usize];
    out[0..4].copy_from_slice(&40u32.to_le_bytes());
    out[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    out[8..12].copy_from_slice(&(height as i32).to_le_bytes());
    out[12..14].copy_from_slice(&1u16.to_le_bytes());
    out[14..16].copy_from_slice(&32u16.to_le_bytes());
    out[20..24].copy_from_slice(&((stride * height as usize) as u32).to_le_bytes());
    for y in 0..height as usize {
        let source_y = height as usize - 1 - y;
        let source = source_y * stride;
        let target = 40 + y * stride;
        for x in 0..width as usize {
            let at = source + x * 4;
            let to = target + x * 4;
            out[to] = rgba[at + 2];
            out[to + 1] = rgba[at + 1];
            out[to + 2] = rgba[at];
            out[to + 3] = rgba[at + 3];
        }
    }
    out
}

fn png_format() -> Option<u32> {
    let format = *PNG_FORMAT.get_or_init(|| unsafe { RegisterClipboardFormatW(w!("PNG")) });
    (format != 0).then_some(format)
}

/// 将完整原始文本写回系统剪贴板，返回写入后的剪贴板序列号。
pub fn write_text(text: &str) -> Result<u32, String> {
    write_formats(&[(CF_UNICODETEXT.0 as u32, utf16_bytes(text))])
}

/// 把文件列表写回剪贴板：`CF_HDROP` + `CF_UNICODETEXT`。
pub fn write_files(paths: &[String]) -> Result<u32, String> {
    if paths.is_empty() {
        return Err("没有可写回的文件".into());
    }
    let drop = build_hdrop(paths);
    let text = utf16_bytes(&files_content(paths));
    write_formats(&[(CF_HDROP.0 as u32, drop), (CF_UNICODETEXT.0 as u32, text)])
}

/// 把 PNG 图片写回剪贴板：生成 `CF_DIB` 后立即释放中间 RGBA 位图，降低写回峰值。
pub fn write_image(png: &[u8]) -> Result<u32, String> {
    let bitmap = cpui::Bitmap::from_png(png).map_err(|err| format!("无法读取图片：{err}"))?;
    let (width, height) = bitmap.size();
    let dib = rgba_to_dib(bitmap.rgba(), width, height);
    drop(bitmap);
    let mut formats = vec![(CF_DIB.0 as u32, dib)];
    if let Some(format) = png_format() {
        formats.push((format, png.to_vec()));
    }
    write_formats(&formats)
}

fn utf16_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len().saturating_mul(2) + 2);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// 构造 `CF_HDROP` 的 DROPFILES 内存块：20 字节头 + UTF-16 路径列表 + 双空终止。
fn build_hdrop(paths: &[String]) -> Vec<u8> {
    const HEADER: usize = std::mem::size_of::<DropFiles>();
    let mut bytes = vec![0u8; HEADER];
    bytes[0..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
    bytes[16..20].copy_from_slice(&1i32.to_le_bytes());
    for path in paths {
        for unit in path.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// 依次写入多种格式，返回关闭剪贴板后的序列号。
fn write_formats(formats: &[(u32, Vec<u8>)]) -> Result<u32, String> {
    unsafe {
        if let Err(err) = OpenClipboard(None) {
            return Err(format!("OpenClipboard: {err}"));
        }
        let result = (|| -> Result<u32, String> {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            for (format, bytes) in formats {
                set_clipboard_bytes(*format, bytes)?;
            }
            Ok(GetClipboardSequenceNumber())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// 在已打开的剪贴板上写入一块内存数据。成功后所有权转移给系统。
unsafe fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))
            .map_err(|e| format!("GlobalAlloc: {e}"))?;
        let pointer = GlobalLock(hmem);
        if pointer.is_null() {
            let _ = windows::Win32::Foundation::GlobalFree(Some(hmem));
            return Err("GlobalLock 失败".into());
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, bytes.len());
        }
        let _ = GlobalUnlock(hmem);
        if let Err(err) = SetClipboardData(format, Some(HANDLE(hmem.0))) {
            let _ = windows::Win32::Foundation::GlobalFree(Some(hmem));
            return Err(format!("SetClipboardData: {err}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_source_lookup_resolves_a_process_executable() {
        let source = process_exe(std::process::id()).unwrap();
        let source = std::path::Path::new(&source);
        assert!(source.is_absolute());
        assert_eq!(
            source.file_name(),
            std::env::current_exe().unwrap().file_name(),
        );
    }

    fn hdrop_bytes(paths: &[&str], wide: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[16..20].copy_from_slice(&(wide as i32).to_le_bytes());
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
    fn hdrop_paths_become_a_list() {
        let single = parse_hdrop(&hdrop_bytes(&[r"F:\备份\新建文件夹"], true)).unwrap();
        assert_eq!(single, vec![r"F:\备份\新建文件夹"]);

        let multi = parse_hdrop(&hdrop_bytes(&[r"C:\a.txt", r"D:\报告.docx"], true)).unwrap();
        assert_eq!(multi, vec![r"C:\a.txt", r"D:\报告.docx"]);

        let ansi = parse_hdrop(&hdrop_bytes(&[r"C:\folder"], false)).unwrap();
        assert_eq!(ansi, vec![r"C:\folder"]);
    }

    #[test]
    fn hdrop_round_trip() {
        let paths = vec![
            r"F:\备份\新建文件夹".to_string(),
            r"D:\报告.docx".to_string(),
        ];
        let bytes = build_hdrop(&paths);
        assert_eq!(parse_hdrop(&bytes), Some(paths));
    }

    #[test]
    fn wide_data_without_flag_is_detected() {
        let mut bytes = hdrop_bytes(&[r"F:\code\vibecoding\剪切板\target"], true);
        bytes[16..20].copy_from_slice(&0i32.to_le_bytes());
        assert_eq!(
            parse_hdrop(&bytes),
            Some(vec![r"F:\code\vibecoding\剪切板\target".to_string()])
        );
        let ansi = hdrop_bytes(&[r"C:\folder"], false);
        assert_eq!(parse_hdrop(&ansi), Some(vec![r"C:\folder".to_string()]));
    }

    #[test]
    fn malformed_hdrop_is_rejected() {
        assert_eq!(parse_hdrop(&[]), None);
        assert_eq!(parse_hdrop(&hdrop_bytes(&[], true)), None);
        assert_eq!(parse_hdrop(&vec![0u8; HEADER_SIZE - 1]), None);
        let mut bad = hdrop_bytes(&[r"C:\x"], true);
        bad[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_hdrop(&bad), None);
        let out_of_range = bad.len() as u32 + 1;
        bad[0..4].copy_from_slice(&out_of_range.to_le_bytes());
        assert_eq!(parse_hdrop(&bad), None);
    }

    fn dib_2x2() -> Vec<u8> {
        let mut bytes = vec![0u8; 40];
        bytes[0..4].copy_from_slice(&40u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&2i32.to_le_bytes());
        bytes[8..12].copy_from_slice(&2i32.to_le_bytes());
        bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 255, 255, 0, 255, 0, 255]);
        bytes.extend_from_slice(&[255, 0, 0, 255, 255, 255, 255, 255]);
        bytes
    }

    #[test]
    fn dib_is_flipped_and_converted_to_rgba() {
        let (width, height, rgba) = dib_to_rgba(&dib_2x2()).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(&rgba[0..8], &[0, 0, 255, 255, 255, 255, 255, 255]);
        assert_eq!(&rgba[8..16], &[255, 0, 0, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn dib_round_trip_keeps_pixels() {
        let rgba = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let dib = rgba_to_dib(&rgba, 2, 2);
        let (width, height, decoded) = dib_to_rgba(&dib).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(decoded, rgba.to_vec());
    }

    #[test]
    fn zero_alpha_dib_is_treated_as_opaque() {
        let mut bytes = dib_2x2();
        for at in (40..bytes.len()).step_by(4) {
            bytes[at + 3] = 0;
        }
        let (_, _, rgba) = dib_to_rgba(&bytes).unwrap();
        assert!(rgba.iter().skip(3).step_by(4).all(|alpha| *alpha == 255));
    }

    #[test]
    fn unsupported_dib_is_rejected() {
        let mut bytes = dib_2x2();
        bytes[14..16].copy_from_slice(&16u16.to_le_bytes());
        assert!(dib_to_rgba(&bytes).is_err());
        bytes[14..16].copy_from_slice(&24u16.to_le_bytes());
        bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
        assert!(dib_to_rgba(&bytes).is_err());
        assert!(dib_to_rgba(&bytes[..30]).is_err());
    }
}
