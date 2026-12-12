#[derive(Debug, Clone)]
pub struct HistoryItem {
    pub id: i64,
    pub content: String,
    pub created_at: i64,
    pub last_copied_at: i64,
    pub copy_count: i64,
    pub is_pinned: bool,
}

impl HistoryItem {
    /// 列表预览：压平换行、限制字符数，不用于写回。
    pub fn preview(&self, max_chars: usize) -> String {
        let flat = self.content.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ");
        let mut preview: String = flat.chars().take(max_chars).collect();
        if flat.chars().count() > max_chars {
            preview.push('…');
        }
        preview
    }
}
