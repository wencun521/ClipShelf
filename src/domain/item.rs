use std::path::Path;

/// 历史记录的内容类型。数据库里用整数保存，旧记录默认为文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ItemKind {
    #[default]
    Text,
    Image,
    Files,
}

impl ItemKind {
    pub fn code(self) -> i64 {
        match self {
            Self::Text => 0,
            Self::Image => 1,
            Self::Files => 2,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Image,
            2 => Self::Files,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HistoryItem {
    pub id: i64,
    pub kind: ItemKind,
    /// 文本正文；文件记录是换行分隔的路径列表；图片记录是尺寸描述，仅用于检索。
    pub content: String,
    /// 最近一次复制时识别到的来源程序路径。
    pub source_exe: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    /// 内容大小：文件记录是路径对应文件的总字节数，图片是 PNG 字节数，文本是 UTF-8 字节数。
    pub byte_size: u64,
    /// 列表用的缩略图 PNG。列表查询只取这一列，避免把原图读进内存。
    pub thumbnail: Option<Vec<u8>>,
    /// 原图 PNG，只在打开详情（`Command::Get`）时加载。
    pub image: Option<Vec<u8>>,
    pub created_at: i64,
    pub last_copied_at: i64,
    pub copy_count: i64,
    pub is_pinned: bool,
    pub is_favorite: bool,
}

impl HistoryItem {
    /// 列表预览：压平换行、限制字符数，不用于写回。
    pub fn preview(&self, max_chars: usize) -> String {
        let text = match self.kind {
            ItemKind::Text => self
                .content
                .replace("\r\n", " ")
                .replace(['\n', '\r', '\t'], " "),
            ItemKind::Files => {
                let names = self.file_names();
                let mut joined: String = names.iter().take(3).cloned().collect::<Vec<_>>().join("、");
                if names.len() > 3 {
                    joined.push_str(&format!(" 等 {} 项", names.len()));
                }
                joined
            }
            ItemKind::Image => format!("图片 {} × {}", self.image_width, self.image_height),
        };
        truncate_chars(&text, max_chars)
    }

    /// 文件记录的路径列表；文本和图片记录返回空。
    pub fn file_paths(&self) -> Vec<&str> {
        if self.kind != ItemKind::Files {
            return Vec::new();
        }
        self.content
            .split("\r\n")
            .filter(|path| !path.is_empty())
            .collect()
    }

    /// 文件记录里每个路径的文件名部分，用于列表预览。
    pub fn file_names(&self) -> Vec<String> {
        self.file_paths()
            .iter()
            .map(|path| {
                Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| (*path).to_string())
            })
            .collect()
    }

    pub fn file_count(&self) -> usize {
        self.file_paths().len()
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut preview: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        preview.push('…');
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(content: &str) -> HistoryItem {
        HistoryItem {
            id: 1,
            kind: ItemKind::Files,
            content: content.into(),
            source_exe: None,
            image_width: 0,
            image_height: 0,
            byte_size: 0,
            thumbnail: None,
            image: None,
            created_at: 0,
            last_copied_at: 0,
            copy_count: 1,
            is_pinned: false,
            is_favorite: false,
        }
    }

    #[test]
    fn text_preview_flattens_and_truncates() {
        let mut item = HistoryItem {
            id: 1,
            kind: ItemKind::Text,
            content: "第一行\r\n第二行".into(),
            source_exe: None,
            image_width: 0,
            image_height: 0,
            byte_size: 0,
            thumbnail: None,
            image: None,
            created_at: 0,
            last_copied_at: 0,
            copy_count: 1,
            is_pinned: false,
            is_favorite: false,
        };
        assert_eq!(item.preview(40), "第一行 第二行");
        item.content = "abcdef".into();
        assert_eq!(item.preview(3), "abc…");
    }

    #[test]
    fn file_preview_uses_names_and_count() {
        let item = files("C:\\资料\\报告.docx\r\nD:\\备份\\照片");
        assert_eq!(item.file_count(), 2);
        assert_eq!(item.preview(40), "报告.docx、照片");
        assert_eq!(item.file_names(), vec!["报告.docx", "照片"]);

        let many = files("C:\\a\r\nC:\\b\r\nC:\\c\r\nC:\\d");
        assert_eq!(many.preview(40), "a、b、c 等 4 项");
    }

    #[test]
    fn kind_codes_round_trip() {
        for kind in [ItemKind::Text, ItemKind::Image, ItemKind::Files] {
            assert_eq!(ItemKind::from_code(kind.code()), kind);
        }
        assert_eq!(ItemKind::from_code(99), ItemKind::Text);
    }
}
