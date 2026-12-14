//! 雾银与深色主题、标题栏标记和系统图标。

use std::sync::OnceLock;

use cpui::{Bitmap, Color, Theme, Ui};

/// 浅色用银灰窗口衬托白色内容面板，深色保留系统的深浅层次。
pub(crate) fn light_theme() -> Theme {
    Theme {
        background: Color::hex(0xf2f3f5),
        surface: Color::hex(0xffffff),
        foreground: Color::hex(0x202124),
        muted: Color::hex(0xe9ebef),
        muted_foreground: Color::hex(0x686d76),
        border: Color::hex(0xe2e4e8),
        ..Theme::light().with_accent(Color::hex(0x25262a))
    }
}

pub(crate) fn dark_theme() -> Theme {
    Theme {
        background: Color::hex(0x191a1d),
        surface: Color::hex(0x242529),
        foreground: Color::hex(0xf2f3f5),
        muted: Color::hex(0x34353a),
        muted_foreground: Color::hex(0xb0b3bb),
        border: Color::hex(0x393b40),
        ..Theme::dark().with_accent(Color::hex(0xe4e5ea))
    }
}

/// 标题栏的单色叠纸标记随主题切换，托盘和任务栏仍使用彩色位图。
pub(crate) fn title_mark(ui: &mut Ui<'_>) {
    let theme = ui.theme();
    ui.canvas(23, 23).paint(|p| {
        for (offset, opacity) in [(0., 0.24), (3., 0.47), (6., 1.)] {
            p.rounded(
                cpui::Rect::new(offset, offset, 16., 16.),
                4.,
                theme.accent.alpha(opacity),
            );
        }
        for (y, width) in [(11., 8.), (14., 8.), (17., 5.)] {
            p.rounded(
                cpui::Rect::new(10., y, width, 1.3),
                0.6,
                theme.accent_foreground,
            );
        }
    });
}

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
