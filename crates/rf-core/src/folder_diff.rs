//! Recursive folder tree comparison and sync candidates, pure over two directory paths.
//!
//! Compares two folder hierarchies by case-insensitive relative path, timestamp (within [`TIME_SLACK_MS`]
//! to tolerate FAT/exFAT 2-second granularity), and byte size. Never follows symlinks or modifies files.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::panecompare::{TIME_SLACK_MS, name_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiffStatus {
    OnlyLeft,
    OnlyRight,
    NewerLeft,
    NewerRight,
    DifferentSize,
    KindMismatch,
    Identical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub rel_path: String,
    pub is_dir: bool,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_ms: Option<i64>,
    pub right_ms: Option<i64>,
    pub status: DiffStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub only_left: usize,
    pub only_right: usize,
    pub newer_left: usize,
    pub newer_right: usize,
    pub different: usize,
    pub identical: usize,
}

impl DiffSummary {
    pub fn total(&self) -> usize {
        self.only_left + self.only_right + self.newer_left + self.newer_right + self.different + self.identical
    }

    pub fn differences(&self) -> usize {
        self.only_left + self.only_right + self.newer_left + self.newer_right + self.different
    }
}

#[derive(Clone, Debug)]
pub struct DiffOptions {
    pub ignore_names: Vec<String>,
    pub max_entries: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self { ignore_names: Vec::new(), max_entries: 100_000 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiffResult {
    pub rows: Vec<DiffRow>,
    pub summary: DiffSummary,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncDir {
    LeftToRight,
    RightToLeft,
}

#[derive(Clone, Debug)]
struct WalkEntry {
    rel_display: String,
    is_dir: bool,
    size: u64,
    modified_ms: i64,
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

fn walk_tree(
    root: &Path,
    ignored: &HashSet<String>,
    max_entries: usize,
    cancelled: &dyn Fn() -> bool,
) -> std::io::Result<(BTreeMap<String, WalkEntry>, bool)> {
    let mut out = BTreeMap::new();
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), String::new(), String::new())];
    while let Some((dir, rel_disp_prefix, rel_key_prefix)) = stack.pop() {
        if cancelled() {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            if dir == root {
                return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "folder cannot be opened"));
            }
            continue;
        };
        for item in rd {
            if cancelled() {
                break;
            }
            let Ok(entry) = item else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            let key_part = name_key(&name);
            if ignored.contains(&key_part) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            let is_dir = meta.is_dir();
            let rel_display = if rel_disp_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_disp_prefix}/{name}")
            };
            let rel_key = if rel_key_prefix.is_empty() {
                key_part
            } else {
                format!("{rel_key_prefix}/{key_part}")
            };
            if out.len() >= max_entries {
                truncated = true;
                return Ok((out, truncated));
            }
            if is_dir {
                stack.push((entry.path(), rel_display.clone(), rel_key.clone()));
            }
            out.insert(
                rel_key,
                WalkEntry {
                    rel_display,
                    is_dir,
                    size: if is_dir { 0 } else { meta.len() },
                    modified_ms: if is_dir { 0 } else { mtime_ms(&meta) },
                },
            );
        }
    }
    Ok((out, truncated))
}

fn classify_pair(l: &WalkEntry, r: &WalkEntry) -> DiffStatus {
    match (l.is_dir, r.is_dir) {
        (true, true) => return DiffStatus::Identical,
        (true, false) | (false, true) => return DiffStatus::KindMismatch,
        (false, false) => {}
    }
    if l.modified_ms != 0 && r.modified_ms != 0 {
        let gap = l.modified_ms - r.modified_ms;
        if gap > TIME_SLACK_MS {
            return DiffStatus::NewerLeft;
        }
        if gap < -TIME_SLACK_MS {
            return DiffStatus::NewerRight;
        }
    }
    if l.size != r.size {
        return DiffStatus::DifferentSize;
    }
    DiffStatus::Identical
}

/// Recursively compares `left_root` and `right_root`. Never follows symlinks.
pub fn compare_trees(
    left_root: &Path,
    right_root: &Path,
    opts: &DiffOptions,
    cancelled: &dyn Fn() -> bool,
) -> std::io::Result<DiffResult> {
    let ignored: HashSet<String> = opts.ignore_names.iter().map(|s| name_key(s.trim())).filter(|s| !s.is_empty()).collect();
    let (left_map, trunc_l) = walk_tree(left_root, &ignored, opts.max_entries, cancelled)?;
    if cancelled() {
        return Ok(DiffResult::default());
    }
    let (right_map, trunc_r) = walk_tree(right_root, &ignored, opts.max_entries, cancelled)?;
    if cancelled() {
        return Ok(DiffResult::default());
    }

    let mut rows = Vec::with_capacity(left_map.len() + right_map.len());
    let mut summary = DiffSummary::default();

    for (k, l) in &left_map {
        if let Some(r) = right_map.get(k) {
            let status = classify_pair(l, r);
            match status {
                DiffStatus::Identical => summary.identical += 1,
                DiffStatus::NewerLeft => summary.newer_left += 1,
                DiffStatus::NewerRight => summary.newer_right += 1,
                DiffStatus::DifferentSize | DiffStatus::KindMismatch => summary.different += 1,
                DiffStatus::OnlyLeft | DiffStatus::OnlyRight => {}
            }
            rows.push(DiffRow {
                rel_path: l.rel_display.clone(),
                is_dir: l.is_dir && r.is_dir,
                left_size: (!l.is_dir).then_some(l.size),
                right_size: (!r.is_dir).then_some(r.size),
                left_ms: (!l.is_dir && l.modified_ms != 0).then_some(l.modified_ms),
                right_ms: (!r.is_dir && r.modified_ms != 0).then_some(r.modified_ms),
                status,
            });
        } else {
            summary.only_left += 1;
            rows.push(DiffRow {
                rel_path: l.rel_display.clone(),
                is_dir: l.is_dir,
                left_size: (!l.is_dir).then_some(l.size),
                right_size: None,
                left_ms: (!l.is_dir && l.modified_ms != 0).then_some(l.modified_ms),
                right_ms: None,
                status: DiffStatus::OnlyLeft,
            });
        }
    }

    for (k, r) in &right_map {
        if left_map.contains_key(k) {
            continue;
        }
        summary.only_right += 1;
        rows.push(DiffRow {
            rel_path: r.rel_display.clone(),
            is_dir: r.is_dir,
            left_size: None,
            right_size: (!r.is_dir).then_some(r.size),
            left_ms: None,
            right_ms: (!r.is_dir && r.modified_ms != 0).then_some(r.modified_ms),
            status: DiffStatus::OnlyRight,
        });
    }

    rows.sort_by(|a, b| name_key(&a.rel_path).cmp(&name_key(&b.rel_path)));
    Ok(DiffResult { rows, summary, truncated: trunc_l || trunc_r })
}

/// Returns rows eligible to copy in the requested sync direction (`KindMismatch` is excluded).
pub fn sync_candidates(rows: &[DiffRow], dir: SyncDir) -> Vec<&DiffRow> {
    rows.iter()
        .filter(|r| match dir {
            SyncDir::LeftToRight => matches!(r.status, DiffStatus::OnlyLeft | DiffStatus::NewerLeft | DiffStatus::DifferentSize),
            SyncDir::RightToLeft => matches!(r.status, DiffStatus::OnlyRight | DiffStatus::NewerRight | DiffStatus::DifferentSize),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rf-folder-diff-{tag}-{}", std::process::id()));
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

    fn write_with_time(path: &Path, data: &[u8], mtime: SystemTime) {
        if let Some(par) = path.parent() {
            std::fs::create_dir_all(par).unwrap();
        }
        std::fs::write(path, data).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let _ = f.set_modified(mtime);
    }

    #[test]
    fn compares_recursive_trees_across_all_statuses() {
        let s = Scratch::new("all");
        let l = s.0.join("left");
        let r = s.0.join("right");
        let t_old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let t_new = t_old + Duration::from_secs(60);

        write_with_time(&l.join("same.txt"), b"hello", t_old);
        write_with_time(&r.join("SAME.txt"), b"hello", t_old + Duration::from_millis(1500)); // within FAT slack
        write_with_time(&l.join("sub/only_left.txt"), b"123", t_old);
        write_with_time(&r.join("sub/only_right.txt"), b"1234", t_old);
        write_with_time(&l.join("sub/newer.txt"), b"new", t_new);
        write_with_time(&r.join("sub/newer.txt"), b"old", t_old);
        write_with_time(&l.join("diffsize.bin"), b"12", t_old);
        write_with_time(&r.join("diffsize.bin"), b"12345", t_old);
        write_with_time(&l.join("kind"), b"file", t_old);
        std::fs::create_dir_all(r.join("kind/nested")).unwrap();
        write_with_time(&l.join(".git/ignored"), b"x", t_old);

        let opts = DiffOptions { ignore_names: vec![".git".into()], max_entries: 10_000 };
        let res = compare_trees(&l, &r, &opts, &|| false).unwrap();

        let status = |p: &str| res.rows.iter().find(|row| row.rel_path.eq_ignore_ascii_case(p)).map(|row| row.status);
        assert_eq!(status("same.txt"), Some(DiffStatus::Identical));
        assert_eq!(status("sub"), Some(DiffStatus::Identical));
        assert_eq!(status("sub/only_left.txt"), Some(DiffStatus::OnlyLeft));
        assert_eq!(status("sub/only_right.txt"), Some(DiffStatus::OnlyRight));
        assert_eq!(status("sub/newer.txt"), Some(DiffStatus::NewerLeft));
        assert_eq!(status("diffsize.bin"), Some(DiffStatus::DifferentSize));
        assert_eq!(status("kind"), Some(DiffStatus::KindMismatch));
        assert_eq!(status(".git/ignored"), None);

        let ltr = sync_candidates(&res.rows, SyncDir::LeftToRight);
        assert!(ltr.iter().any(|x| x.rel_path == "sub/only_left.txt"));
        assert!(ltr.iter().any(|x| x.rel_path == "sub/newer.txt"));
        assert!(ltr.iter().any(|x| x.rel_path == "diffsize.bin"));
        assert!(!ltr.iter().any(|x| x.rel_path == "kind"));

        let rtl = sync_candidates(&res.rows, SyncDir::RightToLeft);
        assert!(rtl.iter().any(|x| x.rel_path == "sub/only_right.txt"));
        assert!(!rtl.iter().any(|x| x.rel_path == "sub/newer.txt"));
    }

    #[test]
    fn cancellation_stops_comparison_cleanly() {
        let s = Scratch::new("cancel");
        let l = s.0.join("l");
        let r = s.0.join("r");
        std::fs::create_dir_all(&l).unwrap();
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(l.join("a.txt"), b"x").unwrap();
        let res = compare_trees(&l, &r, &DiffOptions::default(), &|| true).unwrap();
        assert!(res.rows.is_empty());
    }
}
