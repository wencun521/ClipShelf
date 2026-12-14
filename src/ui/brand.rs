//! 应用图标：内嵌 `docs/brand` 导出的位图，托盘、窗口与设置页共用同一份。

use std::sync::OnceLock;

use cpui::Bitmap;

/// 256 × 256 彩色图标，由 `docs/brand/tools/export-icons.ps1` 导出。
const ICON_PNG: &[u8] = include_bytes!("../../docs/brand/assets/export/icon-256.png");

/// 应用图标，解码一次后复用。托盘按系统小图标尺寸自行缩放。
pub(crate) fn icon() -> &'static Bitmap {
    static ICON: OnceLock<Bitmap> = OnceLock::new();
    ICON.get_or_init(|| Bitmap::from_png(ICON_PNG).expect("内嵌的 icon-256.png 应能解码"))
}

#[cfg(test)]
mod tests {
    use super::icon;

    #[test]
    fn embedded_icon_decodes() {
        assert_eq!(icon().size(), (256, 256));
    }
}
