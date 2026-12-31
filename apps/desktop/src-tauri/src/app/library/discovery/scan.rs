//! Disk work is performed outside the writer. Only the complete snapshot is published.
use super::{reject, Error, FileRow, Folder};
use crate::app::safe_output_filesystem::{
    open_verified_file, validate_output_component, validate_output_root_for_read,
    ValidatedOutputRoot,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub(super) fn media(name: &str) -> Option<&'static str> {
    match Path::new(name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "mkv" => Some("video/x-matroska"),
        "mp3" => Some("audio/mpeg"),
        "m4a" => Some("audio/mp4"),
        "wav" => Some("audio/wav"),
        "flac" => Some("audio/flac"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}
pub(super) fn supported(name: &str) -> bool {
    let path = Path::new(name);
    media(name).is_some()
        || (super::super::search::files::supported(path)
            && !name.to_ascii_lowercase().ends_with(".bin"))
        || matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "epub" | "mobi" | "azw3" | "jpg" | "jpeg" | "png" | "webp"
        )
}

fn excluded(name: &str, meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Hidden, system, offline or recall-on-access files can contain private data
        // or trigger a cloud download simply by opening a handle.
        if meta.file_attributes() & (0x2 | 0x4 | 0x1000 | 0x40000 | 0x400000) != 0 {
            return true;
        }
    }
    crate::storage::is_symlink_or_reparse(meta)
        || name.starts_with(['.', '~'])
        || name.eq_ignore_ascii_case("LinkVaultData")
        || validate_output_component(name).is_err()
}

fn modified(meta: &Metadata) -> Option<i64> {
    meta.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}

pub(super) fn open(
    root: &ValidatedOutputRoot,
    path: &Path,
    bytes: u64,
    stamp: i64,
) -> Option<File> {
    let parent = validate_output_root_for_read(path.parent()?).ok()?;
    if !parent.canonical_path().starts_with(root.canonical_path()) {
        return None;
    }
    let file = open_verified_file(path, bytes, root.canonical_path()).ok()?;
    let meta = file.metadata().ok()?;
    if modified(&meta)? != stamp || excluded(path.file_name()?.to_str()?, &meta) {
        return None;
    }
    Some(file)
}

fn fingerprint(
    root: &ValidatedOutputRoot,
    path: &Path,
    meta: &Metadata,
    buffer: &mut [u8],
) -> Option<FileRow> {
    let stamp = modified(meta)?;
    let bytes = meta.len();
    let mut file = open(root, path, bytes, stamp)?;
    let mut hash = Sha256::new();
    let mut remaining = bytes;
    while remaining > 0 {
        let n = file.read(buffer).ok()?;
        if n == 0 {
            return None;
        }
        remaining = remaining.checked_sub(n as u64)?;
        hash.update(&buffer[..n]);
    }
    let after = file.metadata().ok()?;
    if modified(&after)? != stamp || after.len() != bytes {
        return None;
    }
    Some(FileRow {
        relative: path.strip_prefix(root.path()).ok()?.to_str()?.to_owned(),
        name: path.file_name()?.to_str()?.to_owned(),
        bytes,
        modified: stamp,
        digest: format!("{:x}", hash.finalize()),
    })
}

pub(super) struct Scan {
    pub files: Vec<FileRow>,
    pub skipped: usize,
}

pub(super) fn root(path: &Path, data: &Path) -> Result<ValidatedOutputRoot, Error> {
    let root = validate_output_root_for_read(path)
        .map_err(|_| reject("Folder unavailable. Check its location and permissions."))?;
    let data = data
        .canonicalize()
        .map_err(|_| reject("Could not verify the library data folder."))?;
    if path.parent().is_none()
        || root.canonical_path().starts_with(&data)
        || data.starts_with(root.canonical_path())
    {
        return Err(reject(
            "Choose a media folder outside LinkedVault’s application data.",
        ));
    }
    Ok(root)
}

// Existing provider libraries retain their own access and playback rules.
fn managed_paths(db: &rusqlite::Connection) -> Result<std::collections::HashSet<String>, Error> {
    let mut query=db.prepare("SELECT path FROM artifacts
        UNION ALL SELECT original_path FROM newspaper_pages WHERE original_path IS NOT NULL
        UNION ALL SELECT optimized_path FROM newspaper_pages WHERE optimized_path IS NOT NULL
        UNION ALL SELECT locator FROM newspaper_clipping_roots WHERE kind='download_snapshot'
        UNION ALL SELECT output_dir||'/'||class_name FROM coursera_jobs
        UNION ALL SELECT output_root||'/'||json_extract(request_json,'$.className') FROM workflow_runs
            WHERE provider='coursera' AND json_valid(request_json) AND json_extract(request_json,'$.className') IS NOT NULL")?;
    let rows = query.query_map([], |r| {
        r.get::<_, String>(0)
            .map(|s| s.to_lowercase().replace('\\', "/"))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn collect(
    db: &rusqlite::Connection,
    folder: &Folder,
    data: &Path,
) -> Result<Scan, Error> {
    let root = root(&folder.path, data)?;
    let managed = managed_paths(db)?;
    let owned =
        |path: &Path| managed.contains(&path.to_string_lossy().to_lowercase().replace('\\', "/"));
    if folder.path.ancestors().any(owned) {
        return Err(reject("This folder belongs to a provider library."));
    }
    let mut pending = vec![folder.path.clone()];
    let mut files = Vec::new();
    let mut skipped = 0;
    let mut buffer = vec![0; 256 * 1024];
    let mut visited = 0;
    while let Some(dir) = pending.pop() {
        let trusted = validate_output_root_for_read(&dir)
            .map_err(|_| reject("A folder changed during the scan. Try again."))?;
        if !trusted.canonical_path().starts_with(root.canonical_path()) {
            return Err(reject("Folder moved during scan."));
        }
        if dir.join("manifest.json").exists() {
            skipped += 1;
            continue;
        }
        let entries = fs::read_dir(&dir)
            .map_err(|_| reject("Cannot read a folder. Previous scan retained."))?;
        for entry in entries {
            visited += 1;
            if visited > 50000 {
                return Err(reject(
                    "Too many entries. Choose a smaller folder or turn off subfolders.",
                ));
            }
            let Ok(entry) = entry else {
                skipped += 1;
                continue;
            };
            let path: PathBuf = entry.path();
            let Ok(name) = entry.file_name().into_string() else {
                skipped += 1;
                continue;
            };
            let Ok(meta) = fs::symlink_metadata(&path) else {
                skipped += 1;
                continue;
            };
            if excluded(&name, &meta) || owned(&path) {
                skipped += 1;
                continue;
            }
            if meta.is_dir() {
                if folder.recursive {
                    pending.push(path);
                }
            } else if meta.is_file() && meta.len() > 0 && supported(&name) {
                if let Some(file) = fingerprint(&root, &path, &meta, &mut buffer) {
                    files.push(file);
                } else {
                    skipped += 1;
                }
            } else {
                skipped += 1;
            }
        }
    }
    files.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    Ok(Scan { files, skipped })
}
