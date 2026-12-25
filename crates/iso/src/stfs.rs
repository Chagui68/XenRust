//! Xbox 360 STFS packages (`LIVE`, `PIRS`, `CON `): downloadable content as the console stores it
//! under `Content\0000000000000000\<title id>\<content type>\<package>`.
//!
//! The package is a 4 KiB-block filesystem behind a metadata header. Every 170 data blocks are
//! preceded by a level-0 hash table (one copy in read-only "female" packages, two otherwise); a
//! level-1 table follows the first 170 blocks of every 28 900, and so on. Each hash entry also
//! holds the next block of its file, for files not stored in consecutive blocks.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const BLOCK: u64 = 0x1000;
const HASHES_PER_TABLE: u32 = 0xAA;
const LEVEL1_SPAN: u32 = 0x70E4;
const ENTRY_SIZE: usize = 0x40;

/// What a package header says about its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StfsInfo {
    pub title_id: u32,
    /// `2` for marketplace content (DLC), `0x000B_0000` for title updates.
    pub content_type: u32,
    pub display_name: String,
}

/// One file or folder of a package, with its path inside it (`\`-separated).
#[derive(Debug, Clone)]
pub struct StfsEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u32,
    start_block: u32,
    blocks: u32,
    consecutive: bool,
}

/// An open STFS package.
pub struct StfsPackage {
    file: File,
    pub info: StfsInfo,
    pub entries: Vec<StfsEntry>,
    first_block: u64,
    /// `0` for read-only packages (one copy of each hash table), `1` for two copies.
    shift: u32,
    /// Which copy of the level-0 table is active when the package has only that level.
    top_copy: u64,
    single_level: bool,
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn le24(b: &[u8], o: usize) -> u32 {
    u32::from(b[o]) | u32::from(b[o + 1]) << 8 | u32::from(b[o + 2]) << 16
}

/// Reads the metadata header (`magic`, ids and display name); fails for anything else.
fn parse_info(head: &[u8]) -> io::Result<StfsInfo> {
    if head.len() < 0x491 || !matches!(&head[..4], b"LIVE" | b"PIRS" | b"CON ") {
        return Err(invalid("not an STFS package"));
    }
    let name: Vec<u16> = head[0x411..0x491]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c))
        .take_while(|&c| c != 0)
        .collect();
    Ok(StfsInfo {
        title_id: be32(head, 0x360),
        content_type: be32(head, 0x344),
        display_name: String::from_utf16_lossy(&name),
    })
}

/// Reads only a package's header, for listing many packages quickly.
pub fn read_info(path: &Path) -> io::Result<StfsInfo> {
    let mut head = vec![0u8; 0x491];
    File::open(path)?.read_exact(&mut head)?;
    parse_info(&head)
}

/// Packages of `title_id` and `content_type` in `dir` and its subfolders (a few levels deep,
/// so the console's `Content\0000000000000000\<title>\<type>` layout and plain folders both work),
/// sorted by display name.
pub fn find_packages(dir: &Path, title_id: u32, content_type: u32) -> Vec<(PathBuf, StfsInfo)> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 5 {
                    walk(&p, depth + 1, out);
                }
            } else {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, 0, &mut files);
    let mut found: Vec<_> = files
        .into_iter()
        .filter_map(|p| {
            let info = read_info(&p).ok()?;
            (info.title_id == title_id && info.content_type == content_type).then_some((p, info))
        })
        .collect();
    found.sort_by(|a, b| a.1.display_name.cmp(&b.1.display_name));
    found
}

impl StfsPackage {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut head = vec![0u8; 0x491];
        file.read_exact(&mut head)?;
        let info = parse_info(&head)?;
        let header_size = u64::from(be32(&head, 0x340));
        let separation = head[0x37B];
        let mut pkg = Self {
            file,
            info,
            entries: Vec::new(),
            first_block: (header_size + 0xFFF) & !0xFFF,
            shift: u32::from(separation & 1 == 0),
            top_copy: u64::from(separation >> 1 & 1),
            single_level: be32(&head, 0x395) <= HASHES_PER_TABLE,
        };
        let table_blocks = u32::from(head[0x37C]) | u32::from(head[0x37D]) << 8;
        let mut block = le24(&head, 0x37E);
        let mut raw = Vec::new();
        for _ in 0..table_blocks {
            let table = pkg.read_block(block)?;
            if table.len() as u64 != BLOCK {
                return Err(invalid("STFS package is cut off"));
            }
            raw.extend(table);
            block = pkg.next_block(block)?;
        }
        pkg.entries = parse_entries(&raw)?;
        Ok(pkg)
    }

    /// The backing block (counting hash tables) that holds data block `n`.
    fn backing_block(&self, n: u32) -> u64 {
        let s = self.shift;
        let base = (((n + HASHES_PER_TABLE) / HASHES_PER_TABLE) << s) + n;
        let b = if n < HASHES_PER_TABLE {
            base
        } else if n < LEVEL1_SPAN {
            base + (((n + LEVEL1_SPAN) / LEVEL1_SPAN) << s)
        } else {
            (1 << s) + base + (((n + LEVEL1_SPAN) / LEVEL1_SPAN) << s)
        };
        u64::from(b)
    }

    /// Data block `n`: fewer bytes than a block where the package ends.
    fn read_block(&mut self, n: u32) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; BLOCK as usize];
        self.file.seek(SeekFrom::Start(
            self.first_block + self.backing_block(n) * BLOCK,
        ))?;
        // The last block of a package can be short.
        let mut got = 0;
        while got < buf.len() {
            match self.file.read(&mut buf[got..])? {
                0 => break,
                k => got += k,
            }
        }
        buf.truncate(got);
        Ok(buf)
    }

    /// The block after `n` in its file, from `n`'s level-0 hash entry.
    fn next_block(&mut self, n: u32) -> io::Result<u32> {
        let s = self.shift;
        let table = if n < HASHES_PER_TABLE {
            0
        } else {
            let t = (n / HASHES_PER_TABLE) * (HASHES_PER_TABLE + (1 << s))
                + ((n / LEVEL1_SPAN + 1) << s);
            if n / LEVEL1_SPAN == 0 {
                t
            } else {
                t + (1 << s)
            }
        };
        // shortcut: two-copy packages bigger than one hash table read the first copy; the active
        // copy is in the level-1 entry's status. Fix when such a package with scattered files fails.
        let copy = if s == 1 && self.single_level {
            self.top_copy
        } else {
            0
        };
        let at = self.first_block
            + (u64::from(table) + copy) * BLOCK
            + u64::from(n % HASHES_PER_TABLE) * 0x18
            + 0x15;
        let mut next = [0u8; 3];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut next)?;
        Ok(u32::from(next[0]) << 16 | u32::from(next[1]) << 8 | u32::from(next[2]))
    }

    /// Reads a whole file of the package.
    pub fn read_file(&mut self, entry: &StfsEntry) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(entry.size as usize);
        let mut block = entry.start_block;
        for _ in 0..entry.blocks {
            let data = self.read_block(block)?;
            let take = (entry.size as usize - out.len()).min(data.len());
            out.extend_from_slice(&data[..take]);
            if out.len() == entry.size as usize {
                break;
            }
            if data.len() as u64 != BLOCK {
                return Err(invalid("STFS package is cut off"));
            }
            block = if entry.consecutive {
                block + 1
            } else {
                self.next_block(block)?
            };
        }
        if out.len() != entry.size as usize {
            return Err(invalid("STFS file shorter than its size"));
        }
        Ok(out)
    }

    /// Writes every folder and file of the package under `dir`.
    pub fn extract_to(&mut self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        for entry in self.entries.clone() {
            let host = entry
                .path
                .split('\\')
                .fold(dir.to_path_buf(), |p, part| p.join(part));
            if entry.is_dir {
                fs::create_dir_all(&host)?;
            } else {
                if let Some(parent) = host.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&host, self.read_file(&entry)?)?;
            }
        }
        Ok(())
    }
}

/// File table entries (`0x40` bytes each) into paths. Names come from downloaded packages, so
/// one that could leave the extraction folder rejects the package.
fn parse_entries(raw: &[u8]) -> io::Result<Vec<StfsEntry>> {
    let mut entries: Vec<StfsEntry> = Vec::new();
    for e in raw.as_chunks::<ENTRY_SIZE>().0 {
        let flags = e[0x28];
        let len = usize::from(flags & 0x3F);
        if len == 0 {
            break;
        }
        let name = std::str::from_utf8(&e[..len]).map_err(|_| invalid("STFS name not ASCII"))?;
        if name == "." || name == ".." || name.contains(['\\', '/', ':', '\0']) {
            return Err(invalid("unsafe STFS file name"));
        }
        let parent = i16::from_be_bytes([e[0x32], e[0x33]]);
        let path = match parent {
            -1 => name.to_string(),
            p => {
                let dir = entries
                    .get(p as usize)
                    .filter(|d| d.is_dir)
                    .ok_or_else(|| invalid("STFS entry with a bad parent folder"))?;
                format!("{}\\{name}", dir.path)
            }
        };
        entries.push(StfsEntry {
            path,
            is_dir: flags & 0x80 != 0,
            size: be32(e, 0x34),
            start_block: le24(e, 0x2F),
            blocks: le24(e, 0x29),
            consecutive: flags & 0x40 != 0,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One file table entry: name, flags, first block, block count, parent folder, size.
    struct Entry(&'static str, u8, u32, u32, i16, u32);

    /// A read-only (one hash table copy) package: folder `d`, consecutive `d\a.txt` in blocks 1-2,
    /// and `b.bin` scattered over blocks 4 then 3.
    fn sample() -> Vec<u8> {
        let first = 0x1000usize;
        let mut p = vec![0u8; first + 6 * 0x1000];
        p[..4].copy_from_slice(b"LIVE");
        p[0x340..0x344].copy_from_slice(&0x1000u32.to_be_bytes());
        p[0x344..0x348].copy_from_slice(&2u32.to_be_bytes());
        p[0x360..0x364].copy_from_slice(&0x5553_08CDu32.to_be_bytes());
        p[0x37B] = 1; // read-only: one copy of each hash table
        p[0x37C] = 1; // file table: 1 block, at block 0
        p[0x395..0x399].copy_from_slice(&5u32.to_be_bytes());
        for (i, c) in "Song".encode_utf16().enumerate() {
            p[0x411 + 2 * i..0x413 + 2 * i].copy_from_slice(&c.to_be_bytes());
        }
        // Backing block 0 is the hash table; data block n is backing block n + 1.
        let data = |n: usize| first + (n + 1) * 0x1000;
        p[first + 4 * 0x18 + 0x15..first + 4 * 0x18 + 0x18].copy_from_slice(&[0, 0, 3]);
        let entries = [
            Entry("d", 0x80, 0, 0, -1, 0),
            Entry("a.txt", 0x40, 1, 2, 0, 5000),
            Entry("b.bin", 0, 4, 2, -1, 0x1000 + 10),
        ];
        for (i, Entry(name, flags, start, blocks, parent, size)) in entries.iter().enumerate() {
            let e = &mut p[data(0) + i * 0x40..data(0) + (i + 1) * 0x40];
            e[..name.len()].copy_from_slice(name.as_bytes());
            e[0x28] = flags | name.len() as u8;
            e[0x29..0x2C].copy_from_slice(&blocks.to_le_bytes()[..3]);
            e[0x2F..0x32].copy_from_slice(&start.to_le_bytes()[..3]);
            e[0x32..0x34].copy_from_slice(&parent.to_be_bytes());
            e[0x34..0x38].copy_from_slice(&size.to_be_bytes());
        }
        p[data(1)..data(1) + 0x1000].fill(b'a');
        p[data(2)..data(2) + 0x1000].fill(b'A');
        p[data(4)..data(4) + 0x1000].fill(b'x');
        p[data(3)..data(3) + 0x1000].fill(b'y');
        p
    }

    #[test]
    fn data_blocks_skip_their_hash_tables() {
        let path = std::env::temp_dir().join(format!("xenrust_stfs_{}.bin", std::process::id()));
        fs::write(&path, sample()).unwrap();
        let mut pkg = StfsPackage::open(&path).unwrap();
        // Read-only: 170 data blocks after each table, the level-1 table after the first 170.
        assert_eq!(pkg.backing_block(0), 1);
        assert_eq!(pkg.backing_block(169), 170);
        assert_eq!(pkg.backing_block(170), 173);
        pkg.shift = 1; // two copies of every table
        assert_eq!(pkg.backing_block(0), 2);
        assert_eq!(pkg.backing_block(170), 176);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn extracts_folders_consecutive_and_scattered_files() {
        let dir = std::env::temp_dir().join(format!("xenrust_stfs_x{}", std::process::id()));
        let path = dir.with_extension("bin");
        fs::write(&path, sample()).unwrap();
        let info = read_info(&path).unwrap();
        assert_eq!((info.title_id, info.content_type), (0x5553_08CD, 2));
        assert_eq!(info.display_name, "Song");
        StfsPackage::open(&path).unwrap().extract_to(&dir).unwrap();
        let a = fs::read(dir.join("d").join("a.txt")).unwrap();
        assert_eq!((a.len(), a[0], a[4999]), (5000, b'a', b'A'));
        let b = fs::read(dir.join("b.bin")).unwrap();
        assert_eq!((b.len(), b[0], b[0x1000]), (0x1000 + 10, b'x', b'y'));
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_cut_off_package_is_an_error_not_zeros() {
        let dir = std::env::temp_dir().join(format!("xenrust_stfs_c{}", std::process::id()));
        let path = dir.with_extension("bin");
        let whole = sample();
        // `b.bin` starts in the last block and needs all of it.
        let extract = |len: usize| {
            fs::write(&path, &whole[..len])?;
            StfsPackage::open(&path)?.extract_to(&dir)
        };
        assert!(extract(whole.len()).is_ok());
        for blocks in 1..=5 {
            let len = whole.len() - blocks * 0x1000;
            assert!(extract(len).is_err(), "{blocks} blocks missing");
        }
        assert!(extract(whole.len() - 1).is_err(), "one byte missing");
        let _ = fs::remove_dir_all(&dir);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let mut raw = vec![0u8; ENTRY_SIZE];
        raw[..2].copy_from_slice(b"..");
        raw[0x28] = 2;
        raw[0x32..0x34].copy_from_slice(&(-1i16).to_be_bytes());
        assert!(parse_entries(&raw).is_err());
    }

    /// The Break Free DLC, when the user's copy is unpacked under `generated/dlc_test`.
    #[test]
    #[ignore]
    fn reads_a_real_just_dance_2015_package() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../generated/dlc_test");
        let found = find_packages(&root, 0x5553_08CD, 2);
        let (path, info) = found.first().expect("a JD2015 DLC package");
        assert_eq!(info.display_name, "Ariana Grande ft. Zedd - Break Free");
        let mut pkg = StfsPackage::open(path).unwrap();
        let fat = pkg
            .entries
            .iter()
            .find(|e| e.path.ends_with("secure_fat.gf"))
            .cloned();
        assert_eq!(pkg.read_file(&fat.unwrap()).unwrap().len(), 2001);
    }
}
