//! Safe temp/cache cleanup presets for Disk Usage (`Temizlik` tab).
//!
//! Only removes children inside well-known temporary/shader/cache folders or empties the Recycle Bin,
//! never removing the parent cache folder itself and skipping symlinks and locked files safely.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CleanupKind {
    DirectoryContents(Vec<PathBuf>),
    RecycleBin,
}

#[derive(Clone, Debug)]
pub struct CleanupPreset {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub kind: CleanupKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresetStats {
    pub bytes: u64,
    pub files: u64,
    pub scanning: bool,
    pub cleaning: bool,
    pub last_skipped: u64,
}

fn push_if_exists(out: &mut Vec<PathBuf>, p: PathBuf) {
    if p.exists() {
        out.push(p);
    }
}

/// Builds the list of safe Windows temp/cache cleanup presets for this user account.
pub fn default_presets() -> Vec<CleanupPreset> {
    let local_app = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let mut gpu_dirs = Vec::new();
    let mut dx_dirs = Vec::new();
    if let Some(la) = &local_app {
        push_if_exists(&mut dx_dirs, la.join("D3DSCache"));
        push_if_exists(&mut gpu_dirs, la.join("NVIDIA").join("DXCache"));
        push_if_exists(&mut gpu_dirs, la.join("NVIDIA").join("GLCache"));
        push_if_exists(&mut gpu_dirs, la.join("AMD").join("DxCache"));
    }
    let rf_thumbs = crate::settings::local_data_dir()
        .map(|d| vec![d.join("thumbcache")])
        .unwrap_or_default();

    vec![
        CleanupPreset {
            id: "user-temp",
            title: crate::t!("Kullanıcı geçici dosyaları"),
            desc: crate::t!("Uygulamaların %TEMP% klasöründe bıraktığı geçici dosyalar (kullanımdaki dosyalar atlanır)."),
            kind: CleanupKind::DirectoryContents(vec![std::env::temp_dir()]),
        },
        CleanupPreset {
            id: "win-temp",
            title: crate::t!("Windows geçici dosyaları"),
            desc: crate::t!("Sistem güncellemeleri ve kurulumların C:\\Windows\\Temp altındaki kalıntıları."),
            kind: CleanupKind::DirectoryContents(vec![PathBuf::from(r"C:\Windows\Temp")]),
        },
        CleanupPreset {
            id: "dx-shader",
            title: crate::t!("DirectX gölgelendirici önbelleği"),
            desc: crate::t!("DirectX tarafından oluşturulan yeniden derlenebilir gölgelendirici önbelleği."),
            kind: CleanupKind::DirectoryContents(dx_dirs),
        },
        CleanupPreset {
            id: "gpu-shader",
            title: crate::t!("GPU gölgelendirici önbellekleri"),
            desc: crate::t!("NVIDIA ve AMD sürücü gölgelendirici önbellekleri (gerektiğinde yeniden oluşturulur)."),
            kind: CleanupKind::DirectoryContents(gpu_dirs),
        },
        CleanupPreset {
            id: "rf-thumbs",
            title: crate::t!("FeatherFiles küçük resim önbelleği"),
            desc: crate::t!("Önizleme için diskte tutulan küçük resim önbelleği."),
            kind: CleanupKind::DirectoryContents(rf_thumbs),
        },
        CleanupPreset {
            id: "recycle-bin",
            title: crate::t!("Geri Dönüşüm Kutusu"),
            desc: crate::t!("Tüm sürücülerdeki Geri Dönüşüm Kutusu öğeleri kalıcı olarak boşaltılır."),
            kind: CleanupKind::RecycleBin,
        },
    ]
}

fn scan_dir(root: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

/// Counts total bytes and file/item count for `kind` on a background thread.
pub fn scan_preset(kind: &CleanupKind) -> (u64, u64) {
    match kind {
        CleanupKind::DirectoryContents(dirs) => {
            let mut total_bytes = 0u64;
            let mut total_files = 0u64;
            for d in dirs {
                if d.exists() {
                    let (b, f) = scan_dir(d);
                    total_bytes = total_bytes.saturating_add(b);
                    total_files = total_files.saturating_add(f);
                }
            }
            (total_bytes, total_files)
        }
        CleanupKind::RecycleBin => rf_win::recycle::info().map(|(count, bytes)| (bytes, count)).unwrap_or((0, 0)),
    }
}

fn clean_dir_children(root: &Path) -> (u64, u64, u64) {
    let mut freed = 0u64;
    let mut removed = 0u64;
    let mut skipped = 0u64;
    let Ok(rd) = std::fs::read_dir(root) else { return (0, 0, 0) };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            skipped += 1;
            continue;
        };
        if meta.file_type().is_symlink() {
            skipped += 1;
            continue;
        }
        if meta.is_dir() {
            let (sub_b, sub_r, sub_skip) = clean_dir_children(&path);
            freed = freed.saturating_add(sub_b);
            removed = removed.saturating_add(sub_r);
            skipped = skipped.saturating_add(sub_skip);
            if std::fs::remove_dir(&path).is_ok() {
                removed += 1;
            } else {
                skipped += 1;
            }
        } else {
            let len = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                freed = freed.saturating_add(len);
                removed += 1;
            } else {
                skipped += 1;
            }
        }
    }
    (freed, removed, skipped)
}

/// Safely cleans `kind`, returning `(freed_bytes, removed_items, skipped_locked)`.
/// Never deletes the preset root directories themselves.
pub fn clean_preset(kind: &CleanupKind) -> (u64, u64, u64) {
    match kind {
        CleanupKind::DirectoryContents(dirs) => {
            let (mut freed, mut removed, mut skipped) = (0u64, 0u64, 0u64);
            for d in dirs {
                if d.exists() {
                    let (f, r, s) = clean_dir_children(d);
                    freed = freed.saturating_add(f);
                    removed = removed.saturating_add(r);
                    skipped = skipped.saturating_add(s);
                }
            }
            (freed, removed, skipped)
        }
        CleanupKind::RecycleBin => {
            let (before_items, before_bytes) = rf_win::recycle::info().unwrap_or((0, 0));
            match rf_win::recycle::empty(false) {
                Ok(()) => (before_bytes, before_items, 0),
                Err(_) => (0, 0, before_items),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CleanupKind, clean_preset, default_presets, scan_preset};
    use std::path::PathBuf;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rf-cleanup-{tag}-{}", std::process::id()));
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
    fn scans_and_cleans_children_without_removing_root_dir() {
        let s = Scratch::new("dir");
        std::fs::create_dir_all(s.0.join("nested")).unwrap();
        std::fs::write(s.0.join("a.tmp"), b"12345").unwrap();
        std::fs::write(s.0.join("nested/b.tmp"), b"1234567").unwrap();

        let kind = CleanupKind::DirectoryContents(vec![s.0.clone()]);
        assert_eq!(scan_preset(&kind), (12, 2));
        let (freed, removed, skipped) = clean_preset(&kind);
        assert_eq!(freed, 12);
        assert!(removed >= 3);
        assert_eq!(skipped, 0);
        assert!(s.0.exists(), "preset root folder must stay intact");
        assert_eq!(scan_preset(&kind), (0, 0));
        assert!(!default_presets().is_empty());
    }
}
