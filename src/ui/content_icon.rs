//! 仅根据行预览选择 CPUI 图标，不解析或访问实际资源。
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
}
