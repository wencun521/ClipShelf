use std::path::Path;
use std::sync::Arc;

/// 列表行预览的最大字符数。热表与内存行快照统一按此上限存储。
pub const LIST_PREVIEW_CHARS: usize = 240;

/// 详情抽屉单次渲染的最大文本字符数，超出部分仅在复制/粘贴时按需从冷表提取。
pub const DETAIL_MAX_CHARS: usize = 32_768;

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

/// 完整历史记录（含冷表大文本或原图 PNG），仅在写回剪贴板、另存为、外部预览或单测校验时按单条 ID 读取。
#[derive(Debug, Clone)]
pub struct HistoryItem {
    pub id: i64,
    pub kind: ItemKind,
    /// 文本正文；文件记录是换行分隔的路径列表；图片记录是尺寸描述。
    pub content: String,
    #[cfg(test)]
    pub phrase_name: Option<String>,
    /// 最近一次复制时识别到的来源程序路径。
    #[cfg(test)]
    pub source_exe: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    /// 列表用的缩略图 PNG。
    pub thumbnail: Option<Vec<u8>>,
    /// 原图 PNG，仅单条完整读取（`Command::Get`）时加载。
    pub image: Option<Vec<u8>>,
    pub created_at: i64,
    pub last_copied_at: i64,
    pub copy_count: i64,
    #[cfg(test)]
    pub is_pinned: bool,
    #[cfg(test)]
    pub is_favorite: bool,
}

/// 列表与搜索专用的轻量热表摘要，绝不携带大段文本或原图字节。
#[derive(Debug, Clone)]
pub struct HistorySummary {
    pub id: i64,
    pub kind: ItemKind,
    /// 预压平并截断好的单行预览（上限 `LIST_PREVIEW_CHARS`），列表直接展示。
    pub preview: String,
    pub phrase_name: Option<String>,
    pub source_exe: Option<String>,
    pub file_count: u32,
    /// 文件记录的首个路径，用于按需读取系统文件图标与文件夹判定。
    pub first_path: Option<String>,
    /// 是否支持调用系统图片应用预览。
    pub can_preview: bool,
    /// 压缩态缩略图 PNG，可见行渲染时按需解码进有界 LRU。
    pub thumbnail: Option<Arc<[u8]>>,
    #[cfg(test)]
    pub created_at: i64,
    pub last_copied_at: i64,
    pub copy_count: i64,
    pub is_pinned: bool,
    pub is_favorite: bool,
}

impl HistorySummary {
    /// 控制台等更窄场景在热表预览基础上二次截断。
    pub fn preview_truncated(&self, max_chars: usize) -> String {
        if max_chars >= LIST_PREVIEW_CHARS {
            return self.preview.clone();
        }
        truncate_chars(&self.preview, max_chars)
    }
}

/// 详情抽屉使用的受限记录：大文本在 SQLite 侧截断，原图不驻留原始 PNG 字节。
#[derive(Debug, Clone)]
pub struct DetailItem {
    pub id: i64,
    pub kind: ItemKind,
    /// 文本或文件路径（最多 `DETAIL_MAX_CHARS` 个字符）。
    pub content: String,
    /// 原文是否因超出 `DETAIL_MAX_CHARS` 被截断。
    pub truncated: bool,
    pub byte_size: u64,
    pub phrase_name: Option<String>,
    pub source_exe: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
}

/// 从换行分隔的文件路径正文中单次扫描提取的热表摘要信息，零 `Vec` 中间分配。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesMeta {
    pub preview: String,
    pub file_count: u32,
    pub first_path: Option<String>,
    pub can_preview: bool,
}

impl HistoryItem {
    /// 列表预览：流式压平换行、限制字符数，不对整段大文本做全量拷贝替换。
    #[cfg(test)]
    pub fn preview(&self, max_chars: usize) -> String {
        match self.kind {
            ItemKind::Text => flatten_text_preview(&self.content, max_chars),
            ItemKind::Files => summarize_files(&self.content, max_chars).preview,
            ItemKind::Image => truncate_chars(
                &format!("图片 {} × {}", self.image_width, self.image_height),
                max_chars,
            ),
        }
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

    /// 文件记录里每个路径的文件名部分，用于单测校验。
    #[cfg(test)]
    pub fn file_names(&self) -> Vec<String> {
        self.file_paths()
            .iter()
            .map(|path| extract_file_name(path))
            .collect()
    }

    pub fn file_count(&self) -> usize {
        if self.kind != ItemKind::Files {
            return 0;
        }
        self.content
            .split("\r\n")
            .filter(|path| !path.is_empty())
            .count()
    }
}

/// 流式把 `\r\n`、`\n`、`\r`、`\t` 折叠为空格并截断到 `max_chars` 个字符。
/// 时间与内存复杂度均为 `O(max_chars)`，即使输入是几十 MB 文本也只扫描前几百字节。
pub fn flatten_text_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(256) * 3);
    let mut chars = text.chars().peekable();
    let mut count = 0usize;
    while let Some(ch) = chars.next() {
        let mapped = match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                ' '
            }
            '\n' | '\t' => ' ',
            other => other,
        };
        if count == max_chars {
            out.push('…');
            break;
        }
        out.push(mapped);
        count += 1;
    }
    out
}

/// 单次扫描文件列表字符串，生成预览、总数、首路径和是否含可预览图片。
pub fn summarize_files(content: &str, max_chars: usize) -> FilesMeta {
    let mut count = 0u32;
    let mut first_path: Option<String> = None;
    let mut can_preview = false;
    let mut top_names: [Option<String>; 3] = [None, None, None];

    for path in content.split("\r\n").filter(|p| !p.is_empty()) {
        if first_path.is_none() {
            first_path = Some(path.to_string());
        }
        if !can_preview && has_image_extension(Path::new(path)) {
            can_preview = true;
        }
        if (count as usize) < top_names.len() {
            top_names[count as usize] = Some(extract_file_name(path));
        }
        count = count.saturating_add(1);
    }

    let mut joined = String::new();
    for (idx, name) in top_names.iter().flatten().enumerate() {
        if idx > 0 {
            joined.push('、');
        }
        joined.push_str(name);
    }
    if count > 3 {
        joined.push_str(&format!(" 等 {count} 项"));
    }

    FilesMeta {
        preview: truncate_chars(&joined, max_chars),
        file_count: count,
        first_path,
        can_preview,
    }
}

/// 按扩展名零分配判断是否可能是图片路径。
pub fn has_image_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        [
            "png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff",
        ]
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    })
}

fn extract_file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(256) * 3);
    let mut chars = text.chars();
    for _ in 0..max_chars {
        let Some(ch) = chars.next() else {
            return out;
        };
        out.push(ch);
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(content: &str) -> HistoryItem {
        HistoryItem {
            id: 1,
            kind: ItemKind::Files,
            content: content.into(),
            phrase_name: None,
            source_exe: None,
            image_width: 0,
            image_height: 0,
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
    fn text_preview_flattens_and_truncates_streamingly() {
        let mut item = HistoryItem {
            id: 1,
            kind: ItemKind::Text,
            content: "第一行\r\n第二行".into(),
            phrase_name: None,
            source_exe: None,
            image_width: 0,
            image_height: 0,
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

        // CRLF 恰好处在截断边界时不产生多余省略号，与全量 replace 语义严格一致。
        assert_eq!(flatten_text_preview("abc\r\n", 4), "abc ");
        assert_eq!(flatten_text_preview("abcd\r\n", 4), "abcd…");
        assert_eq!(flatten_text_preview("a\tb\nc\rd", 10), "a b c d");

        // 多 MB 大文本也只扫描头部即可返回。
        let huge = format!("头部\r\n{}", "x".repeat(4 * 1024 * 1024));
        assert_eq!(flatten_text_preview(&huge, 5), "头部 xx…");
    }

    #[test]
    fn file_preview_uses_names_and_count() {
        let item = files("C:\\资料\\报告.docx\r\nD:\\备份\\照片");
        assert_eq!(item.file_count(), 2);
        assert_eq!(item.preview(40), "报告.docx、照片");
        assert_eq!(item.file_names(), vec!["报告.docx", "照片"]);

        let many = files("C:\\a\r\nC:\\b\r\nC:\\c\r\nC:\\d.PNG");
        let meta = summarize_files(&many.content, 40);
        assert_eq!(meta.preview, "a、b、c 等 4 项");
        assert_eq!(meta.file_count, 4);
        assert_eq!(meta.first_path.as_deref(), Some("C:\\a"));
        assert!(meta.can_preview);
    }

    #[test]
    fn kind_codes_round_trip() {
        for kind in [ItemKind::Text, ItemKind::Image, ItemKind::Files] {
            assert_eq!(ItemKind::from_code(kind.code()), kind);
        }
        assert_eq!(ItemKind::from_code(99), ItemKind::Text);
    }
}
