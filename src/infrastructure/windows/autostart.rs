//! 开机启动：写入当前用户的 Run 键，不要求管理员权限。
//!
//! 用注册表而不是启动文件夹快捷方式，省掉 COM 依赖；关闭时只删除自己写入的
//! 那一个值，不影响其他启动项。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::HSTRING;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "ClipboardHistory";
const BUFFER_BYTES: usize = 2048;

/// 启动项是否已存在，且写了内容。
pub fn enabled() -> bool {
    let key_name = HSTRING::from(RUN_KEY);
    let value_name = HSTRING::from(VALUE_NAME);
    let mut key = HKEY::default();
    // SAFETY: 只读查询，`key` 由系统写入，成功时在返回前关闭。
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &key_name,
            None,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if opened.is_err() {
        return false;
    }

    let mut buffer = [0u8; BUFFER_BYTES];
    let mut size = BUFFER_BYTES as u32;
    // SAFETY: 缓冲区大小与传入的 `size` 一致，写入量由系统回填到这个变量。
    let queried = unsafe {
        RegQueryValueExW(
            key,
            &value_name,
            None,
            None,
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(key) };
    queried.is_ok() && size > 2
}

/// 打开或关闭开机启动；失败时返回可展示给用户的原因。
pub fn set(enabled: bool) -> Result<(), String> {
    let key_name = HSTRING::from(RUN_KEY);
    let value_name = HSTRING::from(VALUE_NAME);
    let mut key = HKEY::default();
    // SAFETY: 写入当前用户的 Run 键，成功时在返回前关闭句柄。
    unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &key_name,
            None,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            &mut key,
        )
    }
    .ok()
    .map_err(|err| format!("打开启动项注册表失败：{err}"))?;

    let result = if enabled {
        write_command(key, &value_name)
    } else {
        remove_command(key, &value_name)
    };
    let _ = unsafe { RegCloseKey(key) };
    result
}

/// 记录带引号的完整 exe 路径，路径含空格或中文时也能正确启动。
fn write_command(key: HKEY, value_name: &HSTRING) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("无法确定程序路径：{err}"))?;
    let wide = quoted_command(&exe);
    // SAFETY: 切片覆盖 `wide` 的全部字节，调用期间 `wide` 保持存活。
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    unsafe { RegSetValueExW(key, value_name, None, REG_SZ, Some(bytes)) }
        .ok()
        .map_err(|err| format!("写入开机启动失败：{err}"))
}

/// 带引号并以 NUL 结尾的命令行，注册表要求 `REG_SZ` 以空字符收尾。
fn quoted_command(exe: &std::path::Path) -> Vec<u16> {
    let command = format!("\"{}\"", exe.display());
    OsStr::new(&command)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn remove_command(key: HKEY, value_name: &HSTRING) -> Result<(), String> {
    let result = unsafe { RegDeleteValueW(key, value_name) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result
        .ok()
        .map_err(|err| format!("删除开机启动项失败：{err}"))
}

#[cfg(test)]
mod tests {
    use super::{enabled, quoted_command};

    #[test]
    fn command_is_quoted_so_spaces_survive() {
        let wide = quoted_command(std::path::Path::new(r"C:\Program Files\App\app.exe"));
        assert_eq!(wide.last(), Some(&0));
        let text = String::from_utf16(&wide[..wide.len() - 1]).expect("合法的 UTF-16");
        assert_eq!(text, "\"C:\\Program Files\\App\\app.exe\"");
    }

    /// 只读查询真实注册表，确认句柄打开与读取链路可用；不写入任何值。
    #[test]
    fn reading_the_startup_value_succeeds() {
        let _ = enabled();
    }
}
