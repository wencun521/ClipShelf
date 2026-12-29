//! 使用 Windows 默认图片应用。查看器异步读取 PNG，临时文件随应用退出清理。
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use tempfile::TempPath;
use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

use crate::domain::service::{IMAGE_DOMAIN, bytes_hash};
use crate::domain::{HistoryItem, ItemKind};
use crate::infrastructure::image::looks_like_image;

// 与 Session::upsert 生成文件缩略图时选择的路径保持一致。
pub fn first_image_path(content: &str) -> Option<&Path> {
    content
        .split("\r\n")
        .map(Path::new)
        .find(|p| looks_like_image(p))
}

pub fn available(item: &HistoryItem) -> bool {
    match item.kind {
        ItemKind::Image => true,
        ItemKind::Files => first_image_path(&item.content).is_some(),
        ItemKind::Text => false,
    }
}

#[derive(Default)]
pub struct PreviewFiles {
    files: HashMap<String, TempPath>,
}

impl PreviewFiles {
    pub fn open(&mut self, item: &HistoryItem) -> Result<(), String> {
        if !available(item) {
            return Err("记录中没有图片".into());
        }
        let path = self.resolve(item.kind, &item.content, item.image.as_deref())?;
        let file = HSTRING::from(path.as_os_str());
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &file,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return Err(format!(
                "无法打开图片，请检查默认图片应用（错误 {}）",
                result.0 as isize
            ));
        }
        Ok(())
    }

    fn resolve<'a>(
        &'a mut self,
        kind: ItemKind,
        content: &'a str,
        png: Option<&[u8]>,
    ) -> Result<&'a Path, String> {
        if kind == ItemKind::Files
            && let Some(path) = first_image_path(content)
            && path.is_absolute()
            && path.is_file()
        {
            return Ok(path);
        }
        let png = png
            .filter(|data| !data.is_empty())
            .ok_or("原图不可用，请重新复制")?;
        let key = bytes_hash(IMAGE_DOMAIN, png);
        if !self.files.get(&key).is_some_and(|path| path.is_file()) {
            let mut file = tempfile::Builder::new()
                .prefix("ClipShelf-")
                .suffix(".png")
                .tempfile()
                .map_err(|err| format!("无法创建临时图片：{err}"))?;
            file.write_all(png)
                .map_err(|err| format!("无法写入临时图片：{err}"))?;
            self.files.insert(key.clone(), file.into_temp_path());
        }
        Ok(&self.files[&key])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_files_match_the_first_image_in_a_selection() {
        for name in ["954618.png", "头像.jpg", "照片.JPEG"] {
            let paths = format!("说明.txt\r\n{name}\r\n第二张.png");
            assert_eq!(first_image_path(&paths), Some(Path::new(name)));
        }
        assert_eq!(first_image_path("目录\r\n照片.png.exe"), None);
    }

    #[test]
    fn existing_image_uses_original_path() {
        let original = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.jpg");
        let mut previews = PreviewFiles::default();
        assert_eq!(
            previews
                .resolve(ItemKind::Files, original.to_str().unwrap(), None)
                .unwrap(),
            original
        );
        assert!(previews.files.is_empty());
    }

    #[test]
    fn stored_png_is_reused_and_cleaned_up() {
        let png = include_bytes!("../../../docs/brand/assets/export/icon-16.png");
        let mut previews = PreviewFiles::default();
        let path = previews
            .resolve(ItemKind::Image, "", Some(png))
            .unwrap()
            .to_owned();
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert_eq!(
            previews
                .resolve(ItemKind::Files, "missing.jpg", Some(png))
                .unwrap(),
            path
        );
        assert!(
            previews
                .resolve(ItemKind::Files, "missing.jpg", None)
                .is_err()
        );
        drop(previews);
        assert!(!path.exists());
    }
}
