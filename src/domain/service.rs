use sha2::{Digest, Sha256};

/// 文本记录的去重键前缀为空，保持与旧版本数据库里的哈希一致。
pub const FILES_DOMAIN: &[u8] = b"files:";
pub const IMAGE_DOMAIN: &[u8] = b"image:";

/// 只过滤真正的空字符串；空白字符本身是合法内容，按要求不 trim。
pub fn is_recordable(text: &str) -> bool {
    !text.is_empty()
}

/// 对原始 UTF-8 文本计算 SHA-256，作为去重键。
pub fn content_hash(text: &str) -> String {
    bytes_hash(b"", text.as_bytes())
}

/// 带类型前缀的 SHA-256：避免同一段文字同时作为文本记录和文件路径记录时互相覆盖。
pub fn bytes_hash(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 文件记录的正文表示：路径之间用 CRLF 分隔，与界面和写回保持一致。
pub fn files_content(paths: &[String]) -> String {
    paths.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text_is_not_recordable() {
        assert!(!is_recordable(""));
        assert!(is_recordable(" "));
        assert!(is_recordable("\n"));
    }

    #[test]
    fn hash_is_stable_and_distinguishes_whitespace() {
        assert_eq!(content_hash("abc"), content_hash("abc"));
        assert_ne!(content_hash("abc"), content_hash("abc "));
        assert_eq!(content_hash("abc").len(), 64);
    }

    #[test]
    fn kinds_are_hashed_apart() {
        let text = "C:\\a.txt";
        assert_ne!(
            content_hash(text),
            bytes_hash(FILES_DOMAIN, text.as_bytes())
        );
        assert_ne!(
            bytes_hash(FILES_DOMAIN, b"x"),
            bytes_hash(IMAGE_DOMAIN, b"x")
        );
    }

    #[test]
    fn files_join_with_crlf() {
        let paths = vec!["C:\\a".to_string(), "D:\\b".to_string()];
        assert_eq!(files_content(&paths), "C:\\a\r\nD:\\b");
    }
}
