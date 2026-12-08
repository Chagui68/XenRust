use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use xenrust_iso::{IsoEntry, Xdvdfs};

/// UbiArt IPK v5 package magic (`0x50EC_12BA` big-endian, used by Just Dance 2015 `*_X360.ipk`).
pub const UBIART_IPK_MAGIC: u32 = 0x50EC_12BA;

/// Parsed header of a UbiArt Engine IPK archive (Step 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpkHeader {
    pub version: u32,
    pub platform: u32,
    pub base_offset: u32,
    pub file_count: u32,
    pub compressed: bool,
}

impl IpkHeader {
    /// Parses the 48-byte big-endian UbiArt IPK v5 header.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 48 {
            return None;
        }
        let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if magic != UBIART_IPK_MAGIC {
            return None;
        }
        Some(Self {
            version: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            platform: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            base_offset: u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            file_count: u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            compressed: u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) != 0,
        })
    }
}

/// Virtual filesystem mounting the Xbox 360 ISO disc image (`game:\`, `d:\`, `\Device\Cdrom0\`)
/// plus optional host directory fallback and symbolic links.
pub struct VirtualFs {
    iso: Option<Mutex<Xdvdfs<File>>>,
    host_game_dir: Option<PathBuf>,
    symlinks: Mutex<BTreeMap<String, String>>,
}

impl Default for VirtualFs {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualFs {
    pub fn new() -> Self {
        let mut symlinks = BTreeMap::new();
        symlinks.insert("\\??\\game:".to_string(), "\\Device\\Cdrom0".to_string());
        symlinks.insert("\\??\\d:".to_string(), "\\Device\\Cdrom0".to_string());
        symlinks.insert("game:".to_string(), "\\Device\\Cdrom0".to_string());
        symlinks.insert("d:".to_string(), "\\Device\\Cdrom0".to_string());
        Self {
            iso: None,
            host_game_dir: None,
            symlinks: Mutex::new(symlinks),
        }
    }

    /// Mounts an Xbox 360 XDVDFS `.iso` file at `\Device\Cdrom0` / `game:\`.
    pub fn mount_iso(&mut self, path: &Path) -> Result<(), xenrust_iso::IsoError> {
        let reader = Xdvdfs::open_file(path)?;
        self.iso = Some(Mutex::new(reader));
        Ok(())
    }

    /// Mounts a host directory as a fallback game root if no `.iso` is mounted.
    pub fn mount_host_dir(&mut self, path: PathBuf) {
        self.host_game_dir = Some(path);
    }

    pub fn create_symlink(&self, name: &str, target: &str) {
        let mut map = self.symlinks.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(name.to_ascii_lowercase(), target.to_string());
    }

    pub fn delete_symlink(&self, name: &str) -> bool {
        let mut map = self.symlinks.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&name.to_ascii_lowercase()).is_some()
    }

    pub fn query_symlink(&self, name: &str) -> Option<String> {
        let map = self.symlinks.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&name.to_ascii_lowercase()).cloned()
    }

    /// Resolves an Xbox 360 NT path (e.g. `game:\secure_fat.gf`, `\Device\Cdrom0\default.xex`)
    /// into a normalized relative disc path (`secure_fat.gf`, `default.xex`).
    pub fn resolve_to_disc_path(&self, guest_path: &str) -> String {
        let mut s = guest_path.replace('/', "\\");
        let lower = s.to_ascii_lowercase();
        for prefix in [
            "\\device\\cdrom0\\",
            "\\device\\cdrom0",
            "\\??\\game:\\",
            "\\??\\game:",
            "\\??\\d:\\",
            "\\??\\d:",
            "game:\\",
            "game:",
            "d:\\",
            "d:",
        ] {
            if lower.starts_with(prefix) {
                s = s[prefix.len()..].to_string();
                break;
            }
        }
        s.replace('\\', "/").trim_matches('/').to_string()
    }

    /// Looks up file/directory metadata inside the mounted ISO (or host directory).
    pub fn stat(&self, guest_path: &str) -> Option<(String, bool, u64)> {
        let rel = self.resolve_to_disc_path(guest_path);
        if let Some(iso_mtx) = &self.iso {
            let iso = iso_mtx.lock().unwrap_or_else(|e| e.into_inner());
            if rel.is_empty() {
                return Some((rel, true, 0));
            }
            if let Some(entry) = iso.find(&rel) {
                return Some((entry.path.clone(), entry.is_dir, entry.size));
            }
        }
        if let Some(dir) = &self.host_game_dir {
            let full = dir.join(&rel);
            if let Ok(meta) = std::fs::metadata(&full) {
                return Some((rel, meta.is_dir(), meta.len()));
            }
        }
        None
    }

    /// Lists entry names inside a mounted ISO directory.
    pub fn list_dir(&self, guest_path: &str) -> Vec<String> {
        let rel = self.resolve_to_disc_path(guest_path);
        if let Some(iso_mtx) = &self.iso {
            let iso = iso_mtx.lock().unwrap_or_else(|e| e.into_inner());
            return iso
                .list_dir(&rel)
                .into_iter()
                .map(|e| e.name.clone())
                .collect();
        }
        if let Some(dir) = &self.host_game_dir {
            let full = dir.join(&rel);
            if let Ok(rd) = std::fs::read_dir(full) {
                return rd
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
            }
        }
        Vec::new()
    }

    /// Reads bytes from a mounted disc file starting at `offset`.
    pub fn read_at(&self, disc_path: &str, offset: u64, buf: &mut [u8]) -> Option<usize> {
        if let Some(iso_mtx) = &self.iso {
            let mut iso = iso_mtx.lock().unwrap_or_else(|e| e.into_inner());
            let entry: IsoEntry = iso.find(disc_path)?.clone();
            return iso.read_entry_at(&entry, offset, buf).ok();
        }
        if let Some(dir) = &self.host_game_dir {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = File::open(dir.join(disc_path)).ok()?;
            f.seek(SeekFrom::Start(offset)).ok()?;
            return f.read(buf).ok();
        }
        None
    }
}
