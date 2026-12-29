//! 监听线程读到的一次剪贴板内容。
//! `CF_DIB` 位图在监听线程单次直接编码为原图 PNG + 缩略图，避免二次解码。

use crate::domain::service::{FILES_DOMAIN, IMAGE_DOMAIN, bytes_hash, content_hash, files_content};

#[derive(Debug, Clone)]
pub enum ClipboardCapture {
    Text(String),
    Files(Vec<String>),
    /// 剪贴板直接提供的 PNG 原图字节；缩略图将在后台线程通过 WIC 流式生成。
    Image(Vec<u8>),
    /// 由 `CF_DIB` 单次转换得到的原图 PNG 与缩略图，无需再次解码整张图片。
    PreparedImage {
        png: Vec<u8>,
        thumbnail: Vec<u8>,
        width: u32,
        height: u32,
    },
}

impl ClipboardCapture {
    /// 没有任何可记录的内容（例如只复制了富文本格式）。
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Files(paths) => paths.is_empty(),
            Self::Image(png) | Self::PreparedImage { png, .. } => png.is_empty(),
        }
    }

    /// 图片捕获的原图 PNG 字节引用；文本或文件返回 `None`。
    pub fn image_png(&self) -> Option<&[u8]> {
        match self {
            Self::Image(png) | Self::PreparedImage { png, .. } => Some(png),
            _ => None,
        }
    }

    /// 写回抑制用的内容指纹，与入库时使用的去重哈希一致。
    pub fn signature(&self) -> String {
        match self {
            Self::Text(text) => content_hash(text),
            Self::Files(paths) => bytes_hash(FILES_DOMAIN, files_content(paths).as_bytes()),
            Self::Image(png) | Self::PreparedImage { png, .. } => bytes_hash(IMAGE_DOMAIN, png),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Text(_) => "文本",
            Self::Files(_) => "文件",
            Self::Image(_) | Self::PreparedImage { .. } => "图片",
        }
    }
}
