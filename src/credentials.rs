/// Redacts GitHub tokens and embedded URL credentials before logging or displaying.
pub fn redact_sensitive(input: &str) -> String {
    let mut s = input.to_owned();
    // Redact known GitHub token prefixes
    for prefix in ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        while let Some(idx) = s.find(prefix) {
            let tail = &s[idx..];
            let len = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(tail.len());
            s.replace_range(idx..idx + len, "***REDACTED***");
        }
    }
    // Redact https://user:pass@host patterns
    for scheme in ["https://", "http://"] {
        let mut search_from = 0;
        while let Some(rel) = s[search_from..].find(scheme) {
            let start = search_from + rel + scheme.len();
            let rest = &s[start..];
            let end_of_authority = rest
                .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
                .unwrap_or(rest.len());
            let authority = &rest[..end_of_authority];
            if let Some(at_pos) = authority.find('@') {
                s.replace_range(start..start + at_pos, "***");
                search_from = start + 4;
            } else {
                search_from = start + end_of_authority;
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_and_url_credentials() {
        let leaked = "fatal: could not auth ghp_1234567890ABCDEF and github_pat_abc_999 via https://alice:secret@github.com/a/b.git";
        let clean = redact_sensitive(leaked);
        assert!(!clean.contains("ghp_1234567890ABCDEF"));
        assert!(!clean.contains("github_pat_abc_999"));
        assert!(!clean.contains("alice:secret"));
        assert!(clean.contains("https://***@github.com/a/b.git"));
    }
}
