//! 图片入库前的准备：校验 PNG、生成列表缩略图，并统一编码成 PNG。
//!
//! 剪贴板里的图片先被转换成 PNG 字节再进入这里；缩略图单独保存，
//! 列表只解码缩略图，原图只在打开详情时读取。

use std::path::Path;

use cpui::Bitmap;

/// 缩略图长边上限，逻辑像素。列表行高 66，320 足够覆盖高 DPI。
pub const THUMB_MAX: u32 = 320;

/// 图片文件读取上限，避免把超大文件读进内存。
const MAX_FILE_BYTES: u64 = 40 * 1024 * 1024;

pub struct PreparedImage {
    /// 原图 PNG 字节，直接存进数据库。
    pub png: Vec<u8>,
    /// 缩略图 PNG 字节，列表加载。
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// 校验 PNG 并生成缩略图。解码失败或尺寸异常时返回可展示的错误。
pub fn prepare(png: Vec<u8>) -> Result<PreparedImage, String> {
    let bitmap = Bitmap::from_png(&png).map_err(|err| format!("无法读取图片：{err}"))?;
    let (width, height) = bitmap.size();
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let (thumb_width, thumb_height, thumb_rgba) =
        thumbnail_rgba(bitmap.rgba(), width, height, THUMB_MAX);
    let thumbnail = encode_png(&thumb_rgba, thumb_width, thumb_height)?;
    Ok(PreparedImage {
        png,
        thumbnail,
        width,
        height,
    })
}

/// 资源管理器里复制的图片文件：读取并解码。PNG 直接复用原字节，其余走 WIC。
pub fn prepare_file(path: &Path) -> Result<PreparedImage, String> {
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
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        let bytes = std::fs::read(path).map_err(|err| format!("无法读取图片文件：{err}"))?;
        return prepare(bytes);
    }
    let (width, height, rgba) = super::windows::wic::decode(path)?;
    from_rgba(rgba, width, height)
}

/// 按扩展名判断是否可能是图片；实际能否解码仍由 `prepare_file` 决定。
pub fn looks_like_image(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        matches!(
            ext.to_string_lossy().to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff"
        )
    })
}

/// 把已解码的 RGBA 像素编码成原图与缩略图两份 PNG。
fn from_rgba(rgba: Vec<u8>, width: u32, height: u32) -> Result<PreparedImage, String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let png = encode_png(&rgba, width, height)?;
    let (thumb_width, thumb_height, thumb_rgba) = thumbnail_rgba(&rgba, width, height, THUMB_MAX);
    let thumbnail = encode_png(&thumb_rgba, thumb_width, thumb_height)?;
    Ok(PreparedImage {
        png,
        thumbnail,
        width,
        height,
    })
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

/// 等比缩小到长边不超过 `max`；原图本来就小则原样返回。
fn thumbnail_rgba(rgba: &[u8], width: u32, height: u32, max: u32) -> (u32, u32, Vec<u8>) {
    let longest = width.max(height);
    if longest <= max {
        return (width, height, rgba.to_vec());
    }
    let target_w = ((width as f64 * max as f64 / longest as f64).round() as u32).clamp(1, width);
    let target_h = ((height as f64 * max as f64 / longest as f64).round() as u32).clamp(1, height);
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
    fn thumbnail_keeps_aspect_ratio() {
        let rgba = solid(1000, 500, [1, 2, 3, 255]);
        let png = encode_png(&rgba, 1000, 500).unwrap();
        let prepared = prepare(png).unwrap();
        assert_eq!((prepared.width, prepared.height), (1000, 500));
        let thumb = Bitmap::from_png(&prepared.thumbnail).unwrap();
        assert_eq!(thumb.size(), (320, 160));
        assert_eq!(thumb.rgba(), solid(320, 160, [1, 2, 3, 255]).as_slice());
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let rgba = solid(8, 6, [9, 9, 9, 255]);
        let (w, h, _) = thumbnail_rgba(&rgba, 8, 6, THUMB_MAX);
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
    fn jpeg_file_decodes_through_wic() {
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
        let prepared = prepare_file(&path);
        let _ = std::fs::remove_file(&path);
        let prepared = prepared.unwrap();
        assert_eq!((prepared.width, prepared.height), (8, 8));
        assert_eq!(Bitmap::from_png(&prepared.png).unwrap().size(), (8, 8));
        assert!(Bitmap::from_png(&prepared.thumbnail).is_ok());
    }

    #[test]
    fn png_file_is_read_from_disk() {
        let rgba = solid(6, 4, [12, 34, 56, 255]);
        let png = encode_png(&rgba, 6, 4).unwrap();
        let path = std::env::temp_dir().join(format!(
            "clipshelf-image-file-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, &png).unwrap();
        let prepared = prepare_file(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((prepared.width, prepared.height), (6, 4));
        assert_eq!(prepared.png, png);
        assert!(!prepared.thumbnail.is_empty());
    }
}
