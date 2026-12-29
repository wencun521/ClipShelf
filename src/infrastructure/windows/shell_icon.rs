//! 从 Windows Shell 读取文件/文件夹图标，转成 CPUI 位图并缓存。
//!
//! 只读取列表里第一个路径的图标；同一路径只查询一次，文件图标变化需要重启应用。

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cpui::Bitmap;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

static ICONS: OnceLock<Mutex<HashMap<PathBuf, Option<Bitmap>>>> = OnceLock::new();

/// 路径对应文件或文件夹的图标；失败时返回 `None`，由调用方回退到内置图标。
pub fn for_path(path: &Path) -> Option<Bitmap> {
    let cache = ICONS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache.lock().ok().and_then(|icons| icons.get(path).cloned()) {
        return cached;
    }
    let icon = load(path);
    if let Ok(mut icons) = cache.lock() {
        // 图标很小，但路径可能很多；超过上限时整体清空，避免无界增长。
        if icons.len() >= 256 {
            icons.clear();
        }
        icons.insert(path.to_path_buf(), icon.clone());
    }
    icon
}

/// 窗口收起到托盘时释放所有已缓存的 Shell 文件/应用图标位图。
pub fn clear_cache() {
    if let Some(cache) = ICONS.get()
        && let Ok(mut icons) = cache.lock()
    {
        icons.clear();
        icons.shrink_to_fit();
    }
}

fn load(path: &Path) -> Option<Bitmap> {
    let path = path.to_str()?;
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path and `info` is a live struct.
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info as *mut _),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if result == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let bitmap = icon_to_bitmap(info.hIcon);
    // SAFETY: the icon came from SHGetFileInfoW and is no longer used.
    let _ = unsafe { DestroyIcon(info.hIcon) };
    bitmap
}

fn icon_to_bitmap(icon: HICON) -> Option<Bitmap> {
    let mut info = ICONINFO::default();
    // SAFETY: `info` is a live struct and `icon` is a valid HICON.
    unsafe { GetIconInfo(icon, &mut info as *mut _) }.ok()?;
    let result = color_bitmap_to_rgba(info.hbmColor);
    // SAFETY: both bitmaps belong to the ICONINFO and are no longer used.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
    }
    result
}

fn color_bitmap_to_rgba(bitmap: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<Bitmap> {
    if bitmap.is_invalid() {
        return None;
    }
    let mut header = BITMAP::default();
    // SAFETY: `header` is a live BITMAP and `bitmap` is a valid HBITMAP.
    let read = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0),
            size_of::<BITMAP>() as i32,
            Some(&mut header as *mut _ as *mut c_void),
        )
    };
    if read == 0 {
        return None;
    }
    let (width, height) = (header.bmWidth.max(0) as u32, header.bmHeight.max(0) as u32);
    if width == 0 || height == 0 {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // 负高度表示自上而下，省一次翻转。
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: the screen DC is only used to read pixels into `pixels`.
    let dc = unsafe { GetDC(None) };
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut info as *mut _,
            DIB_RGB_COLORS,
        )
    };
    // SAFETY: the DC came from GetDC and is released once.
    unsafe {
        ReleaseDC(None, dc);
    }
    if lines == 0 {
        return None;
    }
    let mut has_alpha = false;
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        has_alpha |= pixel[3] != 0;
    }
    // 少数旧图标没有 alpha 通道，避免整张图透明。
    if !has_alpha {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Bitmap::from_rgba(width, height, pixels)
}
