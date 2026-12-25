//! Saved content (XContent packages) as host folders (ADR-024):
//! `<save root>/<title id>/<content type>/<file name>/` holds the package's files, and
//! `<file name>.header` next to it keeps the title's 0x134-byte `XCONTENT_DATA` for enumeration.

use std::path::{Path, PathBuf};

/// Size of `XCONTENT_DATA`: device, type, display name (128 UTF-16), file name (42 bytes), pad.
pub const CONTENT_DATA_SIZE: usize = 0x134;

pub const ERROR_PATH_NOT_FOUND: u32 = 3;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_PARAMETER: u32 = 0x57;
pub const ERROR_INVALID_NAME: u32 = 0x7B;
pub const ERROR_ALREADY_EXISTS: u32 = 0xB7;

fn type_dir(root: &Path, title_id: u32, content_type: u32) -> PathBuf {
    root.join(format!("{title_id:08X}"))
        .join(format!("{content_type:08X}"))
}

/// The `file_name` of an `XCONTENT_DATA`, if it is a plain folder name.
pub fn file_name(data: &[u8; CONTENT_DATA_SIZE]) -> Option<String> {
    let raw = &data[0x108..0x132];
    let name = &raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())];
    let name = std::str::from_utf8(name).ok()?;
    is_plain_name(name).then(|| name.to_owned())
}

/// Whether `name` stays in the folder it is joined to. Windows drops dots and spaces at the end
/// of a name, so `.. ` and `...` lead out too, and a drive letter starts the path over.
pub fn is_plain_name(name: &str) -> bool {
    !name.trim_end_matches(['.', ' ']).is_empty() && !name.contains(['/', '\\', ':'])
}

/// Whether the package an `XCONTENT_DATA` names is on disk.
pub fn exists(root: &Path, title_id: u32, data: &[u8; CONTENT_DATA_SIZE]) -> bool {
    let content_type = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    file_name(data).is_some_and(|n| type_dir(root, title_id, content_type).join(n).is_dir())
}

/// `XamContentDelete` on the host: removes the package folder and its header.
pub fn delete(root: &Path, title_id: u32, data: &[u8; CONTENT_DATA_SIZE]) -> Result<(), u32> {
    if !exists(root, title_id, data) {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let name = file_name(data).ok_or(ERROR_INVALID_NAME)?;
    let content_type = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let types = type_dir(root, title_id, content_type);
    std::fs::remove_dir_all(types.join(&name)).map_err(|_| ERROR_ACCESS_DENIED)?;
    // A package copied in by hand has none.
    let _ = std::fs::remove_file(types.join(format!("{name}.header")));
    Ok(())
}

/// `XamContentCreateEx` on the host: makes or opens the package folder as `mode`
/// (`flags & 0xF`: 1 create new, 2 create always, 3 open existing, 4 open always,
/// 5 truncate existing). Returns the folder and the disposition (1 created, 2 opened).
pub fn create(
    root: &Path,
    title_id: u32,
    data: &[u8; CONTENT_DATA_SIZE],
    mode: u32,
) -> Result<(PathBuf, u32), u32> {
    let name = file_name(data).ok_or(ERROR_INVALID_NAME)?;
    let content_type = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let types = type_dir(root, title_id, content_type);
    let dir = types.join(&name);
    let exists = dir.is_dir();
    let recreate = match (mode, exists) {
        (1, true) => return Err(ERROR_ALREADY_EXISTS),
        (3 | 5, false) => return Err(ERROR_PATH_NOT_FOUND),
        (3 | 4, true) => return Ok((dir, 2)),
        (2 | 5, true) => true,
        (1 | 2 | 4, false) => false,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let io = |_| ERROR_PATH_NOT_FOUND;
    if recreate {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    std::fs::create_dir_all(&dir).map_err(io)?;
    std::fs::write(types.join(format!("{name}.header")), data).map_err(io)?;
    Ok((dir, 1))
}

/// Installs a downloadable content package (STFS, content type 2) as a package folder under
/// `root`, unpacked once: later calls see its header and skip it. Returns whether it unpacked.
pub fn install_dlc(root: &Path, package: &Path) -> std::io::Result<bool> {
    let mut pkg = xenrust_iso::stfs::StfsPackage::open(package)?;
    let name = package
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.len() <= 42 && is_plain_name(n))
        .ok_or_else(|| std::io::Error::other("DLC file name is not a content name"))?;
    let types = type_dir(root, pkg.info.title_id, pkg.info.content_type);
    let header = types.join(format!("{name}.header"));
    if header.is_file() {
        return Ok(false);
    }
    let dir = types.join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?; // an unpack cut short: no header yet
    }
    if let Err(e) = pkg.extract_to(&dir) {
        // `list` would take what is there for a package copied in by hand.
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let mut d = [0u8; CONTENT_DATA_SIZE];
    d[..4].copy_from_slice(&1u32.to_be_bytes());
    d[4..8].copy_from_slice(&pkg.info.content_type.to_be_bytes());
    for (i, c) in pkg.info.display_name.encode_utf16().take(127).enumerate() {
        d[8 + 2 * i..10 + 2 * i].copy_from_slice(&c.to_be_bytes());
    }
    d[0x108..0x108 + name.len()].copy_from_slice(name.as_bytes());
    std::fs::write(header, d)?;
    Ok(true)
}

/// The `XCONTENT_DATA` of every package of `content_type`, by file name.
pub fn list(root: &Path, title_id: u32, content_type: u32) -> Vec<[u8; CONTENT_DATA_SIZE]> {
    let types = type_dir(root, title_id, content_type);
    let Ok(entries) = std::fs::read_dir(&types) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let header = std::fs::read(types.join(format!("{name}.header")));
            header
                .ok()
                .and_then(|h| <[u8; CONTENT_DATA_SIZE]>::try_from(h).ok())
                .unwrap_or_else(|| {
                    // A folder copied in by hand: its name stands in for the display name.
                    let mut d = [0u8; CONTENT_DATA_SIZE];
                    d[..4].copy_from_slice(&1u32.to_be_bytes());
                    d[4..8].copy_from_slice(&content_type.to_be_bytes());
                    for (i, c) in name.encode_utf16().take(127).enumerate() {
                        d[8 + 2 * i..10 + 2 * i].copy_from_slice(&c.to_be_bytes());
                    }
                    let n = name.len().min(42);
                    d[0x108..0x108 + n].copy_from_slice(&name.as_bytes()[..n]);
                    d
                })
        })
        .collect()
}
