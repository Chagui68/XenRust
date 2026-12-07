use crate::error::XexError;

/// Big-endian magic `"XEX2"`.
pub const XEX2_MAGIC: [u8; 4] = *b"XEX2";

/// Known XEX2 optional header keys (from Xenia `xex2_info.h`).
pub mod opt_key {
    pub const RESOURCE_INFO: u32 = 0x0000_02FF;
    pub const FILE_FORMAT_INFO: u32 = 0x0000_03FF;
    pub const ORIGINAL_BASE_ADDRESS: u32 = 0x0001_0001;
    pub const ENTRY_POINT: u32 = 0x0001_0100;
    pub const IMAGE_BASE_ADDRESS: u32 = 0x0001_0201;
    pub const IMPORT_LIBRARIES: u32 = 0x0001_03FF;
    pub const CHECKSUM_TIMESTAMP: u32 = 0x0001_8002;
    pub const ORIGINAL_PE_NAME: u32 = 0x0001_83FF;
    pub const STATIC_LIBRARIES: u32 = 0x0002_00FF;
    pub const TLS_INFO: u32 = 0x0002_0104;
    pub const DEFAULT_STACK_SIZE: u32 = 0x0002_0200;
    pub const DEFAULT_FILESYSTEM_CACHE_SIZE: u32 = 0x0002_0301;
    pub const DEFAULT_HEAP_SIZE: u32 = 0x0002_0401;
    pub const SYSTEM_FLAGS: u32 = 0x0003_0000;
    pub const EXECUTION_INFO: u32 = 0x0004_0006;
    pub const EXPORTS_BY_NAME: u32 = 0x00E1_0402;
}

/// Bitflag for 4 KiB pages in `SecurityInfo::image_flags` (otherwise 64 KiB pages).
pub const XEX_IMAGE_PAGE_SIZE_4KB: u32 = 0x1000_0000;

/// Raw entry in the XEX2 optional header directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptHeaderEntry {
    pub key: u32,
    pub value_or_offset: u32,
}

/// Encryption mode stored in `XEX_HEADER_FILE_FORMAT_INFO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionType {
    None,
    Normal,
}

/// Compression mode and metadata stored in `XEX_HEADER_FILE_FORMAT_INFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressionInfo {
    None,
    Basic(Vec<BasicCompressionBlock>),
    Normal {
        window_size: u32,
        first_block_size: u32,
        first_block_hash: [u8; 20],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasicCompressionBlock {
    pub data_size: u32,
    pub zero_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFormatInfo {
    pub encryption: EncryptionType,
    pub compression: CompressionInfo,
}

/// Packed XEX2 32-bit version (`major:4 | minor:4 | build:16 | qfe:8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XexVersion {
    pub raw: u32,
}

impl XexVersion {
    pub const fn new(raw: u32) -> Self {
        Self { raw }
    }

    pub const fn major(self) -> u8 {
        ((self.raw >> 28) & 0xF) as u8
    }

    pub const fn minor(self) -> u8 {
        ((self.raw >> 24) & 0xF) as u8
    }

    pub const fn build(self) -> u16 {
        ((self.raw >> 8) & 0xFFFF) as u16
    }

    pub const fn qfe(self) -> u8 {
        (self.raw & 0xFF) as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionInfo {
    pub media_id: u32,
    pub version: XexVersion,
    pub base_version: XexVersion,
    pub title_id: u32,
    pub platform: u8,
    pub executable_table: u8,
    pub disc_number: u8,
    pub disc_count: u8,
    pub savegame_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsInfo {
    pub slot_count: u32,
    pub raw_data_address: u32,
    pub data_size: u32,
    pub raw_data_size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticLibrary {
    pub name: String,
    pub version_major: u16,
    pub version_minor: u16,
    pub version_build: u16,
    pub approval_type: u8,
    pub version_qfe: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEntry {
    pub name: String,
    pub address: u32,
    pub size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChecksumTimestamp {
    pub checksum: u32,
    pub timestamp: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSectionType {
    Code,
    Data,
    ReadOnlyData,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageDescriptor {
    pub page_count: u32,
    pub section_type: PageSectionType,
    pub data_digest: [u8; 20],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityInfo {
    pub header_size: u32,
    pub image_size: u32,
    pub rsa_signature: [u8; 0x100],
    pub info_size: u32,
    pub image_flags: u32,
    pub load_address: u32,
    pub section_digest: [u8; 20],
    pub import_table_count: u32,
    pub import_table_digest: [u8; 20],
    pub xgd2_media_id: [u8; 16],
    pub aes_key: [u8; 16],
    pub export_table: u32,
    pub header_digest: [u8; 20],
    pub region: u32,
    pub allowed_media_types: u32,
    pub page_descriptors: Vec<PageDescriptor>,
}

impl SecurityInfo {
    /// Page size for this image in bytes (4 KiB if `XEX_IMAGE_PAGE_SIZE_4KB` is set, else 64 KiB).
    pub const fn page_size(&self) -> u32 {
        if (self.image_flags & XEX_IMAGE_PAGE_SIZE_4KB) != 0 {
            0x1000
        } else {
            0x1_0000
        }
    }

    /// Total virtual image size summed from the page descriptors (falls back to `image_size`).
    pub fn total_page_image_size(&self) -> u64 {
        if self.page_descriptors.is_empty() {
            u64::from(self.image_size)
        } else {
            let ps = u64::from(self.page_size());
            self.page_descriptors
                .iter()
                .map(|d| u64::from(d.page_count) * ps)
                .sum()
        }
    }
}

/// Parsed XEX2 file header, optional headers, and security block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XexHeader {
    pub module_flags: u32,
    pub pe_data_offset: u32,
    pub reserved: u32,
    pub security_offset: u32,
    pub opt_headers: Vec<OptHeaderEntry>,
    pub security_info: SecurityInfo,
    pub file_format: FileFormatInfo,
    pub entry_point: Option<u32>,
    pub image_base_address: Option<u32>,
    pub original_base_address: Option<u32>,
    pub original_pe_name: Option<String>,
    pub execution_info: Option<ExecutionInfo>,
    pub tls_info: Option<TlsInfo>,
    pub checksum_timestamp: Option<ChecksumTimestamp>,
    pub default_stack_size: Option<u32>,
    pub default_heap_size: Option<u32>,
    pub default_fs_cache_size: Option<u32>,
    pub system_flags: Option<u32>,
    pub static_libraries: Vec<StaticLibrary>,
    pub resources: Vec<ResourceEntry>,
    pub import_libraries_offset: Option<usize>,
    pub exports_by_name_offset: Option<usize>,
}

impl XexHeader {
    /// Effective guest base address where the PE image is mapped.
    pub fn base_address(&self) -> u32 {
        self.image_base_address
            .unwrap_or(self.security_info.load_address)
    }

    /// Parses the XEX2 header, optional headers, and security info from raw `.xex` bytes.
    pub fn parse(data: &[u8]) -> Result<Self, XexError> {
        if data.len() < 24 {
            return Err(XexError::UnexpectedEof {
                context: "xex2 header",
                needed: 24,
                available: data.len(),
            });
        }
        let magic: [u8; 4] = [data[0], data[1], data[2], data[3]];
        if magic != XEX2_MAGIC {
            return Err(XexError::InvalidMagic(magic));
        }

        let module_flags = read_be_u32(data, 0x04, "module_flags")?;
        let pe_data_offset = read_be_u32(data, 0x08, "header_size/pe_data_offset")?;
        let reserved = read_be_u32(data, 0x0C, "reserved")?;
        let security_offset = read_be_u32(data, 0x10, "security_offset")?;
        let header_count = read_be_u32(data, 0x14, "header_count")? as usize;

        let table_bytes = header_count
            .checked_mul(8)
            .and_then(|n| n.checked_add(24))
            .ok_or(XexError::InvalidBounds {
                context: "optional header table",
                offset: 24,
                len: header_count,
            })?;
        if table_bytes > data.len() {
            return Err(XexError::UnexpectedEof {
                context: "optional header table",
                needed: table_bytes,
                available: data.len(),
            });
        }

        let mut opt_headers = Vec::with_capacity(header_count);
        for i in 0..header_count {
            let off = 24 + i * 8;
            opt_headers.push(OptHeaderEntry {
                key: read_be_u32(data, off, "opt_header.key")?,
                value_or_offset: read_be_u32(data, off + 4, "opt_header.value")?,
            });
        }

        let security_info = parse_security_info(data, security_offset as usize)?;

        let mut file_format = None;
        let mut entry_point = None;
        let mut image_base_address = None;
        let mut original_base_address = None;
        let mut original_pe_name = None;
        let mut execution_info = None;
        let mut tls_info = None;
        let mut checksum_timestamp = None;
        let mut default_stack_size = None;
        let mut default_heap_size = None;
        let mut default_fs_cache_size = None;
        let mut system_flags = None;
        let mut static_libraries = Vec::new();
        let mut resources = Vec::new();
        let mut import_libraries_offset = None;
        let mut exports_by_name_offset = None;

        for entry in &opt_headers {
            match entry.key {
                opt_key::FILE_FORMAT_INFO => {
                    file_format = Some(parse_file_format_info(
                        data,
                        entry.value_or_offset as usize,
                    )?);
                }
                opt_key::ENTRY_POINT => entry_point = Some(entry.value_or_offset),
                opt_key::IMAGE_BASE_ADDRESS => image_base_address = Some(entry.value_or_offset),
                opt_key::ORIGINAL_BASE_ADDRESS => {
                    original_base_address = Some(entry.value_or_offset);
                }
                opt_key::DEFAULT_STACK_SIZE => default_stack_size = Some(entry.value_or_offset),
                opt_key::DEFAULT_FILESYSTEM_CACHE_SIZE => {
                    default_fs_cache_size = Some(entry.value_or_offset);
                }
                opt_key::DEFAULT_HEAP_SIZE => default_heap_size = Some(entry.value_or_offset),
                opt_key::SYSTEM_FLAGS => system_flags = Some(entry.value_or_offset),
                opt_key::ORIGINAL_PE_NAME => {
                    original_pe_name = Some(parse_original_pe_name(
                        data,
                        entry.value_or_offset as usize,
                    )?);
                }
                opt_key::EXECUTION_INFO => {
                    execution_info =
                        Some(parse_execution_info(data, entry.value_or_offset as usize)?);
                }
                opt_key::TLS_INFO => {
                    tls_info = Some(parse_tls_info(data, entry.value_or_offset as usize)?);
                }
                opt_key::CHECKSUM_TIMESTAMP => {
                    let off = entry.value_or_offset as usize;
                    checksum_timestamp = Some(ChecksumTimestamp {
                        checksum: read_be_u32(data, off, "checksum")?,
                        timestamp: read_be_u32(data, off + 4, "timestamp")?,
                    });
                }
                opt_key::STATIC_LIBRARIES => {
                    static_libraries =
                        parse_static_libraries(data, entry.value_or_offset as usize)?;
                }
                opt_key::RESOURCE_INFO => {
                    resources = parse_resources(data, entry.value_or_offset as usize)?;
                }
                opt_key::IMPORT_LIBRARIES => {
                    import_libraries_offset = Some(entry.value_or_offset as usize);
                }
                opt_key::EXPORTS_BY_NAME => {
                    exports_by_name_offset = Some(entry.value_or_offset as usize);
                }
                _ => {}
            }
        }

        let file_format =
            file_format.ok_or(XexError::MissingOptionalHeader(opt_key::FILE_FORMAT_INFO))?;

        Ok(Self {
            module_flags,
            pe_data_offset,
            reserved,
            security_offset,
            opt_headers,
            security_info,
            file_format,
            entry_point,
            image_base_address,
            original_base_address,
            original_pe_name,
            execution_info,
            tls_info,
            checksum_timestamp,
            default_stack_size,
            default_heap_size,
            default_fs_cache_size,
            system_flags,
            static_libraries,
            resources,
            import_libraries_offset,
            exports_by_name_offset,
        })
    }
}

fn parse_security_info(data: &[u8], off: usize) -> Result<SecurityInfo, XexError> {
    let min_end = off.checked_add(0x184).ok_or(XexError::InvalidBounds {
        context: "security_info",
        offset: off,
        len: 0x184,
    })?;
    if min_end > data.len() {
        return Err(XexError::UnexpectedEof {
            context: "security_info",
            needed: min_end,
            available: data.len(),
        });
    }

    let header_size = read_be_u32(data, off, "security_info.header_size")?;
    let image_size = read_be_u32(data, off + 0x004, "security_info.image_size")?;
    let mut rsa_signature = [0u8; 0x100];
    rsa_signature.copy_from_slice(&data[off + 0x008..off + 0x108]);
    let info_size = read_be_u32(data, off + 0x108, "security_info.info_size")?;
    let image_flags = read_be_u32(data, off + 0x10C, "security_info.image_flags")?;
    let load_address = read_be_u32(data, off + 0x110, "security_info.load_address")?;
    let section_digest = read_fixed::<20>(data, off + 0x114, "section_digest")?;
    let import_table_count = read_be_u32(data, off + 0x128, "import_table_count")?;
    let import_table_digest = read_fixed::<20>(data, off + 0x12C, "import_table_digest")?;
    let xgd2_media_id = read_fixed::<16>(data, off + 0x140, "xgd2_media_id")?;
    let aes_key = read_fixed::<16>(data, off + 0x150, "aes_key")?;
    let export_table = read_be_u32(data, off + 0x160, "export_table")?;
    let header_digest = read_fixed::<20>(data, off + 0x164, "header_digest")?;
    let region = read_be_u32(data, off + 0x178, "region")?;
    let allowed_media_types = read_be_u32(data, off + 0x17C, "allowed_media_types")?;
    let page_descriptor_count = read_be_u32(data, off + 0x180, "page_descriptor_count")? as usize;

    let desc_end = page_descriptor_count
        .checked_mul(24)
        .and_then(|n| n.checked_add(min_end))
        .ok_or(XexError::InvalidBounds {
            context: "page_descriptors",
            offset: min_end,
            len: page_descriptor_count,
        })?;
    if desc_end > data.len() {
        return Err(XexError::UnexpectedEof {
            context: "page_descriptors",
            needed: desc_end,
            available: data.len(),
        });
    }

    let mut page_descriptors = Vec::with_capacity(page_descriptor_count);
    for i in 0..page_descriptor_count {
        let p = min_end + i * 24;
        let value = read_be_u32(data, p, "page_descriptor.value")?;
        let section_type = match (value & 0xF) as u8 {
            1 => PageSectionType::Code,
            2 => PageSectionType::Data,
            3 => PageSectionType::ReadOnlyData,
            other => PageSectionType::Unknown(other),
        };
        let page_count = value >> 4;
        let data_digest = read_fixed::<20>(data, p + 4, "page_descriptor.data_digest")?;
        page_descriptors.push(PageDescriptor {
            page_count,
            section_type,
            data_digest,
        });
    }

    Ok(SecurityInfo {
        header_size,
        image_size,
        rsa_signature,
        info_size,
        image_flags,
        load_address,
        section_digest,
        import_table_count,
        import_table_digest,
        xgd2_media_id,
        aes_key,
        export_table,
        header_digest,
        region,
        allowed_media_types,
        page_descriptors,
    })
}

fn parse_file_format_info(data: &[u8], off: usize) -> Result<FileFormatInfo, XexError> {
    let info_size = read_be_u32(data, off, "file_format_info.info_size")? as usize;
    if info_size < 8 {
        return Err(XexError::InvalidBounds {
            context: "file_format_info",
            offset: off,
            len: info_size,
        });
    }
    let slice = slice_at(data, off, info_size, "file_format_info")?;
    let enc_raw = u16::from_be_bytes([slice[4], slice[5]]);
    let comp_raw = u16::from_be_bytes([slice[6], slice[7]]);

    let encryption = match enc_raw {
        0 => EncryptionType::None,
        1 => EncryptionType::Normal,
        other => return Err(XexError::UnsupportedEncryption(other)),
    };

    let compression = match comp_raw {
        0 => CompressionInfo::None,
        1 => {
            let block_count = (info_size - 8) / 8;
            let mut blocks = Vec::with_capacity(block_count);
            for i in 0..block_count {
                let p = 8 + i * 8;
                blocks.push(BasicCompressionBlock {
                    data_size: read_be_u32(slice, p, "basic_block.data_size")?,
                    zero_size: read_be_u32(slice, p + 4, "basic_block.zero_size")?,
                });
            }
            CompressionInfo::Basic(blocks)
        }
        2 => {
            if slice.len() < 36 {
                return Err(XexError::InvalidBounds {
                    context: "normal_compression_info",
                    offset: off,
                    len: info_size,
                });
            }
            let window_size = read_be_u32(slice, 8, "normal.window_size")?;
            let first_block_size = read_be_u32(slice, 12, "normal.first_block_size")?;
            let first_block_hash = read_fixed::<20>(slice, 16, "normal.first_block_hash")?;
            CompressionInfo::Normal {
                window_size,
                first_block_size,
                first_block_hash,
            }
        }
        other => return Err(XexError::UnsupportedCompression(other)),
    };

    Ok(FileFormatInfo {
        encryption,
        compression,
    })
}

fn parse_original_pe_name(data: &[u8], off: usize) -> Result<String, XexError> {
    let size = read_be_u32(data, off, "original_pe_name.size")? as usize;
    if size < 4 {
        return Err(XexError::InvalidBounds {
            context: "original_pe_name",
            offset: off,
            len: size,
        });
    }
    let slice = slice_at(data, off + 4, size - 4, "original_pe_name")?;
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Ok(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn parse_execution_info(data: &[u8], off: usize) -> Result<ExecutionInfo, XexError> {
    let s = slice_at(data, off, 0x18, "execution_info")?;
    Ok(ExecutionInfo {
        media_id: read_be_u32(s, 0x00, "media_id")?,
        version: XexVersion::new(read_be_u32(s, 0x04, "version")?),
        base_version: XexVersion::new(read_be_u32(s, 0x08, "base_version")?),
        title_id: read_be_u32(s, 0x0C, "title_id")?,
        platform: s[0x10],
        executable_table: s[0x11],
        disc_number: s[0x12],
        disc_count: s[0x13],
        savegame_id: read_be_u32(s, 0x14, "savegame_id")?,
    })
}

fn parse_tls_info(data: &[u8], off: usize) -> Result<TlsInfo, XexError> {
    let s = slice_at(data, off, 0x10, "tls_info")?;
    Ok(TlsInfo {
        slot_count: read_be_u32(s, 0x00, "tls.slot_count")?,
        raw_data_address: read_be_u32(s, 0x04, "tls.raw_data_address")?,
        data_size: read_be_u32(s, 0x08, "tls.data_size")?,
        raw_data_size: read_be_u32(s, 0x0C, "tls.raw_data_size")?,
    })
}

fn parse_static_libraries(data: &[u8], off: usize) -> Result<Vec<StaticLibrary>, XexError> {
    let size = read_be_u32(data, off, "static_libraries.size")? as usize;
    if size < 4 {
        return Err(XexError::InvalidBounds {
            context: "static_libraries",
            offset: off,
            len: size,
        });
    }
    let slice = slice_at(data, off + 4, size - 4, "static_libraries")?;
    let count = slice.len() / 16;
    let mut libs = Vec::with_capacity(count);
    for i in 0..count {
        let e = &slice[i * 16..(i + 1) * 16];
        let name_end = e[..8].iter().position(|&b| b == 0).unwrap_or(8);
        libs.push(StaticLibrary {
            name: String::from_utf8_lossy(&e[..name_end]).into_owned(),
            version_major: u16::from_be_bytes([e[8], e[9]]),
            version_minor: u16::from_be_bytes([e[10], e[11]]),
            version_build: u16::from_be_bytes([e[12], e[13]]),
            approval_type: e[14],
            version_qfe: e[15],
        });
    }
    Ok(libs)
}

fn parse_resources(data: &[u8], off: usize) -> Result<Vec<ResourceEntry>, XexError> {
    let size = read_be_u32(data, off, "resource_info.size")? as usize;
    if size < 4 {
        return Err(XexError::InvalidBounds {
            context: "resource_info",
            offset: off,
            len: size,
        });
    }
    let slice = slice_at(data, off + 4, size - 4, "resource_info")?;
    let count = slice.len() / 16;
    let mut resources = Vec::with_capacity(count);
    for i in 0..count {
        let e = &slice[i * 16..(i + 1) * 16];
        let name_end = e[..8].iter().position(|&b| b == 0).unwrap_or(8);
        resources.push(ResourceEntry {
            name: String::from_utf8_lossy(&e[..name_end]).into_owned(),
            address: read_be_u32(e, 8, "resource.address")?,
            size: read_be_u32(e, 12, "resource.size")?,
        });
    }
    Ok(resources)
}

pub(crate) fn read_be_u32(data: &[u8], off: usize, context: &'static str) -> Result<u32, XexError> {
    let s = slice_at(data, off, 4, context)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

pub(crate) fn read_be_u16(data: &[u8], off: usize, context: &'static str) -> Result<u16, XexError> {
    let s = slice_at(data, off, 2, context)?;
    Ok(u16::from_be_bytes([s[0], s[1]]))
}

pub(crate) fn read_le_u16(data: &[u8], off: usize, context: &'static str) -> Result<u16, XexError> {
    let s = slice_at(data, off, 2, context)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

pub(crate) fn read_le_u32(data: &[u8], off: usize, context: &'static str) -> Result<u32, XexError> {
    let s = slice_at(data, off, 4, context)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub(crate) fn slice_at<'a>(
    data: &'a [u8],
    off: usize,
    len: usize,
    context: &'static str,
) -> Result<&'a [u8], XexError> {
    let end = off.checked_add(len).ok_or(XexError::InvalidBounds {
        context,
        offset: off,
        len,
    })?;
    if end > data.len() {
        return Err(XexError::UnexpectedEof {
            context,
            needed: end,
            available: data.len(),
        });
    }
    Ok(&data[off..end])
}

fn read_fixed<const N: usize>(
    data: &[u8],
    off: usize,
    context: &'static str,
) -> Result<[u8; N], XexError> {
    let s = slice_at(data, off, N, context)?;
    let mut out = [0u8; N];
    out.copy_from_slice(s);
    Ok(out)
}
