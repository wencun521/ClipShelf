use sha2::{Digest, Sha256};

/// 只过滤真正的空字符串；空白字符本身是合法内容，按要求不 trim。
pub fn is_recordable(text: &str) -> bool {
    !text.is_empty()
}

/// 对原始 UTF-8 文本计算 SHA-256，作为去重键。
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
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
}
