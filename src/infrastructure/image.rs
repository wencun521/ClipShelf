//! 图片入库与展示的流式处理：
//! - 剪贴板 PNG 与磁盘图片文件统一通过 WIC 按目标尺寸流式缩放生成缩略图，不再整图展开 RGBA；
//! - `CF_DIB` 位图在采集阶段已握有一次 RGBA，直接同时产出原图 PNG 与缩略图；
//! - 详情页预览按视口分辨率上限缩放解码，避免 4K/8K 原图撑高进程内存。

use std::path::Path;

use cpui::Bitmap;

use super::windows::wic::{self, fit_within};
use crate::domain::item::has_image_extension;

/// 列表缩略图包络尺寸（对应列表 `96 × 45` 逻辑像素在 225% 高 DPI 下的物理像素，单张最大仅 ~88 KB RGBA）。
pub const THUMB_MAX_WIDTH: u32 = 216;
pub const THUMB_MAX_HEIGHT: u32 = 102;

/// 图片详情抽屉预览长边上限（抽屉最大 408 × 460 逻辑像素，1280 足够覆盖 275%~300% DPI）。
pub const DETAIL_IMAGE_MAX: u32 = 1280;

/// 文件详情抽屉内附带图片预览的长边上限（抽屉内限高 240 逻辑像素）。
pub const DETAIL_FILE_IMAGE_MAX: u32 = 720;

/// 图片文件读取上限，避免异常超大文件耗时过长。
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub struct PreparedImage {
    /// 原图 PNG 字节，存入冷表。
    pub png: Vec<u8>,
    /// 缩略图 PNG 字节，存入热表供列表按需解码。
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 资源管理器复制图片文件时仅提取轻量缩略图与原始尺寸，不再重编码整张原图入库。
pub struct PreparedFileThumbnail {
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 校验 PNG 并通过 WIC 流式生成缩略图（不解码全尺寸 RGBA）。
pub fn prepare(png: Vec<u8>) -> Result<PreparedImage, String> {
    let scaled = wic::decode_bytes_scaled(&png, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT)?;
    let thumbnail = encode_png(&scaled.rgba, scaled.width, scaled.height)?;
    Ok(PreparedImage {
        png,
        thumbnail,
        width: scaled.orig_width,
        height: scaled.orig_height,
    })
}

/// 由 `CF_DIB` 已经转换出的 RGBA 单次产出原图 PNG 与缩略图，省去二次解码。
pub fn prepare_from_rgba(rgba: &[u8], width: u32, height: u32) -> Result<PreparedImage, String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let (thumb_w, thumb_h, thumb_rgba) =
        thumbnail_rgba(rgba, width, height, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT);
    let thumbnail = encode_png(&thumb_rgba, thumb_w, thumb_h)?;
    let png = encode_png(rgba, width, height)?;
    Ok(PreparedImage {
        png,
        thumbnail,
        width,
        height,
    })
}

/// 资源管理器里复制的图片文件：通过 WIC 文件流直接流式生成缩略图，既不整文件读入内存也不重编码原图。
pub fn prepare_file_thumbnail(path: &Path) -> Result<PreparedFileThumbnail, String> {
    let metadata = std::fs::metadata(path).map_err(|err| format!("无法读取文件信息：{err}"))?;
    if !metadata.is_file() {
        return Err("不是图片文件".into());
    }
    if metadata.len() == 0 {
        return Err("图片文件为空".into());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err("图片文件过大".into());
    }
    let scaled = wic::decode_file_scaled(path, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT)?;
    let thumbnail = encode_png(&scaled.rgba, scaled.width, scaled.height)?;
    Ok(PreparedFileThumbnail {
        thumbnail,
        width: scaled.orig_width,
        height: scaled.orig_height,
    })
}

/// 按视口上限将编码图片字节解码为 `Bitmap`，供详情抽屉展示。
pub fn decode_detail_bytes(bytes: &[u8], max_dim: u32) -> Option<Bitmap> {
    let scaled = wic::decode_bytes_scaled(bytes, max_dim, max_dim).ok()?;
    Bitmap::from_rgba(scaled.width, scaled.height, scaled.rgba)
}

/// 按视口上限将磁盘图片文件解码为 `Bitmap`，供文件详情抽屉展示。
pub fn decode_detail_file(path: &Path, max_dim: u32) -> Option<Bitmap> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let scaled = wic::decode_file_scaled(path, max_dim, max_dim).ok()?;
    Bitmap::from_rgba(scaled.width, scaled.height, scaled.rgba)
}

/// 按扩展名判断是否可能是图片；实际能否解码仍由 WIC 决定。
pub fn looks_like_image(path: &Path) -> bool {
    has_image_extension(path)
}

pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err("图片像素数据长度不符".into());
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
    }
    Ok(out)
}

/// 等比缩小 RGBA 像素到 `(max_width, max_height)` 包络框内（供 `CF_DIB` 内存块直接生成缩略图）。
fn thumbnail_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, Vec<u8>) {
    let (target_w, target_h) = fit_within(width, height, max_width, max_height);
    if (target_w, target_h) == (width, height) {
        return (width, height, rgba.to_vec());
    }
    let mut out = vec![0u8; target_w as usize * target_h as usize * 4];
    for ty in 0..target_h {
        let y0 = (ty as u64 * height as u64 / target_h as u64) as u32;
        let y1 = (((ty as u64 + 1) * height as u64 / target_h as u64) as u32).max(y0 + 1);
        for tx in 0..target_w {
            let x0 = (tx as u64 * width as u64 / target_w as u64) as u32;
            let x1 = (((tx as u64 + 1) * width as u64 / target_w as u64) as u32).max(x0 + 1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for y in y0..y1 {
                let row = y as usize * width as usize * 4;
                for x in x0..x1 {
                    let at = row + x as usize * 4;
                    for (channel, value) in sum.iter_mut().enumerate() {
                        *value += u64::from(rgba[at + channel]);
                    }
                    count += 1;
                }
            }
            let at = (ty as usize * target_w as usize + tx as usize) * 4;
            for (channel, value) in sum.iter().enumerate() {
                out[at + channel] = (value / count) as u8;
            }
        }
    }
    (target_w, target_h, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        color.repeat(width as usize * height as usize)
    }

    #[test]
    fn png_round_trip_keeps_size() {
        let rgba = solid(4, 3, [10, 20, 30, 255]);
        let png = encode_png(&rgba, 4, 3).unwrap();
        let bitmap = Bitmap::from_png(&png).unwrap();
        assert_eq!(bitmap.size(), (4, 3));
        assert_eq!(bitmap.rgba(), rgba.as_slice());
    }

    #[test]
    fn thumbnail_keeps_aspect_ratio_within_list_envelope() {
        let rgba = solid(1000, 500, [1, 2, 3, 255]);
        let png = encode_png(&rgba, 1000, 500).unwrap();
        let prepared = prepare(png).unwrap();
        assert_eq!((prepared.width, prepared.height), (1000, 500));
        let thumb = Bitmap::from_png(&prepared.thumbnail).unwrap();
        // 1000×500 放入 216×102 包络框，高度先触顶 102，宽度等比为 204。
        assert_eq!(thumb.size(), (204, 102));
        assert_eq!(thumb.rgba(), solid(204, 102, [1, 2, 3, 255]).as_slice());

        let direct = prepare_from_rgba(&rgba, 1000, 500).unwrap();
        let direct_thumb = Bitmap::from_png(&direct.thumbnail).unwrap();
        assert_eq!(direct_thumb.size(), (204, 102));
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let rgba = solid(8, 6, [9, 9, 9, 255]);
        let (w, h, _) = thumbnail_rgba(&rgba, 8, 6, THUMB_MAX_WIDTH, THUMB_MAX_HEIGHT);
        assert_eq!((w, h), (8, 6));
    }

    #[test]
    fn invalid_png_is_rejected() {
        assert!(prepare(b"not a png".to_vec()).is_err());
    }

    #[test]
    fn image_file_extensions_are_recognized() {
        for name in ["a.jpg", "b.JPEG", "c.png", "d.bmp", "e.webp", "f.gif"] {
            assert!(looks_like_image(Path::new(name)), "{name} 应识别为图片");
        }
        for name in ["a.txt", "b.pdf", "c"] {
            assert!(!looks_like_image(Path::new(name)), "{name} 不应识别为图片");
        }
    }

    #[test]
    fn jpeg_file_streams_thumbnail_through_wic() {
        let bytes = include_bytes!("../../tests/fixtures/sample.jpg");
        let path = std::env::temp_dir().join(format!(
            "clipshelf-jpeg-file-{}-{}.jpg",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, bytes).unwrap();
        let prepared = prepare_file_thumbnail(&path);
        let detail = decode_detail_file(&path, DETAIL_FILE_IMAGE_MAX);
        let _ = std::fs::remove_file(&path);
        let prepared = prepared.unwrap();
        assert_eq!((prepared.width, prepared.height), (8, 8));
        assert!(Bitmap::from_png(&prepared.thumbnail).is_ok());
        assert_eq!(detail.unwrap().size(), (8, 8));
    }

    #[test]
    fn png_file_streams_thumbnail_without_full_reencode() {
        let rgba = solid(600, 400, [12, 34, 56, 255]);
        let png = encode_png(&rgba, 600, 400).unwrap();
        let path = std::env::temp_dir().join(format!(
            "clipshelf-image-file-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, &png).unwrap();
        let prepared = prepare_file_thumbnail(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((prepared.width, prepared.height), (600, 400));
        let thumb = Bitmap::from_png(&prepared.thumbnail).unwrap();
        assert_eq!(thumb.size(), (153, 102));
    }
}
