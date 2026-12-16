//! 仅根据行预览选择 CPUI 图标，不解析或访问实际资源。
use std::path::Path;

use cpui::{Color, IconName};

pub(crate) fn classify(preview: &str) -> (IconName, Option<Color>) {
    let s = preview.trim();
    let icon = if let Some(hex) = s.strip_prefix('#')
        && hex.len() == 6
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(rgb) = u32::from_str_radix(hex, 16)
    {
        return (IconName::Palette, Some(Color::hex(rgb)));
    } else if s.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.is_empty()
            && !rest.contains(char::is_whitespace)
    }) {
        IconName::Link
    } else if s.starts_with(r"\\")
        || matches!(
            s.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
        )
    {
        IconName::Folder
    } else if s.split_once('@').is_some_and(|(name, host)| {
        !name.is_empty()
            && !host.contains('@')
            && host.contains('.')
            && !s.contains(char::is_whitespace)
    }) {
        IconName::Mail
    } else if matches!(
        s.split_whitespace().next(),
        Some("cargo" | "git" | "npm" | "rustup")
    ) {
        IconName::Terminal
    } else if ["fn ", "let ", "const ", "pub fn ", "def "]
        .iter()
        .any(|prefix| s.starts_with(prefix))
    {
        IconName::Code
    } else {
        IconName::Type
    };
    (icon, None)
}

/// 文本记录的类型名称，与左侧图标保持同一套分类。
pub(crate) fn label(icon: IconName) -> &'static str {
    match icon {
        IconName::Palette => "色值",
        IconName::Link => "链接",
        IconName::Folder => "路径",
        IconName::Mail => "邮箱",
        IconName::Terminal => "命令",
        IconName::Code => "代码",
        _ => "文本",
    }
}

/// Shell 图标不可用时的文件类型图标，按扩展名粗分。
pub(crate) fn file_icon(path: &str) -> IconName {
    let path = Path::new(path);
    if path.is_dir() {
        return IconName::Folder;
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tif" | "tiff"
        | "heic" => IconName::FileImage,
        "rs" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "py" | "go" | "java" | "c" | "cc" | "cpp"
        | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "kt" | "kts" | "lua" | "sh" | "bash"
        | "bat" | "ps1" => IconName::FileCode,
        "json" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" => IconName::FileConfig,
        "md" | "markdown" | "txt" | "log" | "csv" | "tsv" | "pdf" | "doc" | "docx" | "rtf" => {
            IconName::FileText
        }
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => IconName::FileArchive,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" => IconName::FileAudio,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" => IconName::FileVideo,
        "exe" | "dll" | "msi" | "bin" | "so" | "lib" => IconName::FileBinary,
        _ => IconName::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_icons_are_local_hints() {
        for (preview, icon) in [
            ("你好 📋", IconName::Type),
            (" https://example.com ", IconName::Link),
            (r"F:\Projects", IconName::Folder),
            ("a@example.com", IconName::Mail),
            ("cargo build --release", IconName::Terminal),
            ("fn main() {}", IconName::Code),
            ("#2563EB", IconName::Palette),
            ("#12345Z", IconName::Type),
            ("https://example.com 说明", IconName::Type),
        ] {
            assert_eq!(classify(preview).0, icon);
        }
    }

    #[test]
    fn labels_follow_the_same_classification() {
        for (text, expected) in [
            (r"F:\Projects", "路径"),
            ("https://example.com", "链接"),
            ("a@example.com", "邮箱"),
            ("cargo build", "命令"),
            ("fn main() {}", "代码"),
            ("#2563EB", "色值"),
            ("普通文本", "文本"),
        ] {
            assert_eq!(label(classify(text).0), expected);
        }
    }

    #[test]
    fn file_icons_cover_common_types() {
        assert_eq!(file_icon(r"C:\资料\照片.jpg"), IconName::FileImage);
        assert_eq!(file_icon(r"C:\code\main.rs"), IconName::FileCode);
        assert_eq!(file_icon(r"C:\config\app.toml"), IconName::FileConfig);
        assert_eq!(file_icon(r"C:\备份.zip"), IconName::FileArchive);
        assert_eq!(file_icon(r"C:\setup.exe"), IconName::FileBinary);
        assert_eq!(file_icon(r"C:\readme.md"), IconName::FileText);
        assert_eq!(file_icon(r"C:\unknown.xyz"), IconName::File);
    }
}
