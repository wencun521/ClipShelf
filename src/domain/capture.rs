//! 监听线程读到的一次剪贴板内容。图片在进入事件队列前已统一转成 PNG。

use crate::domain::service::{FILES_DOMAIN, IMAGE_DOMAIN, bytes_hash, content_hash, files_content};

#[derive(Debug, Clone)]
pub enum ClipboardCapture {
    Text(String),
    Files(Vec<String>),
    /// PNG 原图字节。
    Image(Vec<u8>),
}

impl ClipboardCapture {
    /// 没有任何可记录的内容（例如只复制了富文本格式）。
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Files(paths) => paths.is_empty(),
            Self::Image(png) => png.is_empty(),
        }
    }

    /// 写回抑制用的内容指纹，与入库时使用的去重哈希一致。
    pub fn signature(&self) -> String {
        match self {
            Self::Text(text) => content_hash(text),
            Self::Files(paths) => bytes_hash(FILES_DOMAIN, files_content(paths).as_bytes()),
            Self::Image(png) => bytes_hash(IMAGE_DOMAIN, png),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Text(_) => "文本",
            Self::Files(_) => "文件",
            Self::Image(_) => "图片",
        }
    }
}
