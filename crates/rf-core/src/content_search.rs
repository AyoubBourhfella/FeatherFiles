//! Lightweight streaming text search (`content:<text>` or `in:<text>`) inside folder trees.
//!
//! Skips binary files (via null-byte sniffing on the first chunk), huge files beyond `max_file_bytes`,
//! symlinks, and heavy build/VCS directories (`.git`, `node_modules`, `target`, `.hg`, `.svn`).

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentQuery {
    pub needle: String,
    pub name_glob: Option<String>,
    pub case_sensitive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentHit {
    pub path: PathBuf,
    pub line: usize,
    pub snippet: String,
}

fn split_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parses a search box query. Returns `Some(ContentQuery)` only when `content:` or `in:` is present
/// with a non-empty search term; returns `None` for normal filename/Windows searches.
pub fn parse_query(raw: &str) -> Option<ContentQuery> {
    let tokens = split_tokens(raw.trim());
    let mut needle: Option<String> = None;
    let mut name_glob: Option<String> = None;
    let mut case_sensitive = false;

    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content:").map(|_| &tok[8..]) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                needle = Some(trimmed.to_string());
            }
        } else if let Some(rest) = lower.strip_prefix("in:").map(|_| &tok[3..]) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                needle = Some(trimmed.to_string());
            }
        } else if lower == "case:1" || lower == "case:true" {
            case_sensitive = true;
        } else if !tok.is_empty() && name_glob.is_none() {
            name_glob = Some(tok);
        }
    }

    needle.map(|needle| ContentQuery { needle, name_glob, case_sensitive })
}

/// Fast binary check on the first chunk of a file: NUL bytes strongly indicate binary content.
pub fn is_likely_binary(sample: &[u8]) -> bool {
    sample.contains(&0)
}

fn is_skipped_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        ".git" | "node_modules" | "target" | ".hg" | ".svn"
    )
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti, mut star, mut match_ti) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn name_matches(name: &str, glob: Option<&str>) -> bool {
    let Some(g) = glob else { return true };
    if g.contains('*') || g.contains('?') {
        wildcard_match(g, name)
    } else {
        name.to_lowercase().contains(&g.to_lowercase())
    }
}

fn is_hidden_entry(name: &str, meta: &std::fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
            return true;
        }
    }
    let _ = meta;
    false
}

fn clip_snippet(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= 160 {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(159).collect();
    out.push('…');
    out
}

fn search_file(path: &Path, needle: &str, needle_lower: &str, case_sensitive: bool) -> Option<ContentHit> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 4096];
    let n = file.read(&mut head).ok()?;
    if n == 0 || is_likely_binary(&head[..n]) {
        return None;
    }
    drop(file);
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(16 * 1024, file);
    let mut buf = Vec::with_capacity(256);
    let mut line_no = 0usize;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => return None,
            Ok(_) => {
                line_no += 1;
                let line = String::from_utf8_lossy(&buf);
                let matched = if case_sensitive {
                    line.contains(needle)
                } else {
                    line.to_lowercase().contains(needle_lower)
                };
                if matched {
                    return Some(ContentHit {
                        path: path.to_path_buf(),
                        line: line_no,
                        snippet: clip_snippet(&line),
                    });
                }
            }
            Err(_) => return None,
        }
    }
}

/// Streams through files under `root`, emitting one [`ContentHit`] per matching file up to `max_results`.
pub fn search_dir(
    root: &Path,
    query: &ContentQuery,
    include_hidden: bool,
    max_file_bytes: u64,
    max_results: usize,
    cancelled: &dyn Fn() -> bool,
    on_hit: &mut dyn FnMut(ContentHit),
) -> usize {
    if query.needle.is_empty() || max_results == 0 {
        return 0;
    }
    let needle_lower = query.needle.to_lowercase();
    let mut hits = 0usize;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if cancelled() || hits >= max_results {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            if cancelled() || hits >= max_results {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if !include_hidden && is_hidden_entry(&name, &meta) {
                continue;
            }
            if meta.is_dir() {
                if !is_skipped_dir(&name) {
                    stack.push(path);
                }
                continue;
            }
            let size = meta.len();
            if size == 0 || size > max_file_bytes {
                continue;
            }
            if !name_matches(&name, query.name_glob.as_deref()) {
                continue;
            }
            if let Some(hit) = search_file(&path, &query.needle, &needle_lower, query.case_sensitive) {
                on_hit(hit);
                hits += 1;
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rf-content-search-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_content_and_in_prefixes_only_when_non_empty() {
        assert_eq!(parse_query("report.pdf"), None);
        assert_eq!(parse_query("content:"), None);
        assert_eq!(
            parse_query("content:TODO"),
            Some(ContentQuery { needle: "TODO".into(), name_glob: None, case_sensitive: false })
        );
        assert_eq!(
            parse_query("*.rs in:\"hello world\" case:1"),
            Some(ContentQuery { needle: "hello world".into(), name_glob: Some("*.rs".into()), case_sensitive: true })
        );
    }

    #[test]
    fn searches_text_skips_binary_huge_and_build_dirs() {
        let s = Scratch::new("walk");
        std::fs::create_dir_all(s.0.join("src")).unwrap();
        std::fs::create_dir_all(s.0.join("node_modules/pkg")).unwrap();
        std::fs::write(s.0.join("src/main.rs"), "fn alpha() {}\n// magic needle here\n").unwrap();
        std::fs::write(s.0.join("src/note.txt"), "nothing relevant\n").unwrap();
        std::fs::write(s.0.join("src/data.bin"), b"magic needle\x00binary").unwrap();
        std::fs::write(s.0.join("src/huge.log"), "magic needle ".repeat(200)).unwrap();
        std::fs::write(s.0.join("node_modules/pkg/index.js"), "magic needle inside node_modules").unwrap();

        let q = parse_query("content:\"magic needle\"").unwrap();
        let mut found = Vec::new();
        let n = search_dir(&s.0, &q, false, 128, 100, &|| false, &mut |h| found.push(h));
        assert_eq!(n, 1);
        assert_eq!(found[0].path, s.0.join("src/main.rs"));
        assert_eq!(found[0].line, 2);
        assert!(found[0].snippet.contains("magic needle"));

        let q_glob = parse_query("*.txt content:magic").unwrap();
        let mut glob_hits = Vec::new();
        assert_eq!(search_dir(&s.0, &q_glob, false, 1024, 100, &|| false, &mut |h| glob_hits.push(h)), 0);
    }
}
