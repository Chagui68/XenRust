use std::fmt;

/// Errors returned while parsing, decrypting, or loading an Xbox 360 XEX2 executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XexError {
    /// Input buffer ended before an expected structure or field.
    UnexpectedEof {
        context: &'static str,
        needed: usize,
        available: usize,
    },
    /// File does not start with the `XEX2` magic bytes (`0x58455832`).
    InvalidMagic([u8; 4]),
    /// An offset or size inside the XEX2 headers points out of bounds or overflows.
    InvalidBounds {
        context: &'static str,
        offset: usize,
        len: usize,
    },
    /// A required optional header (such as `FileFormatInfo`) is missing.
    MissingOptionalHeader(u32),
    /// Encryption type value is unknown or unsupported.
    UnsupportedEncryption(u16),
    /// Compression type value is unknown or unsupported.
    UnsupportedCompression(u16),
    /// An LZX ("normal" compression) chunk did not decompress.
    LzxFailed { chunk: usize },
    /// Decrypted payload is not a multiple of the AES block size (16 bytes).
    UnalignedCiphertext { block_index: usize, len: usize },
    /// None of the known XEX2 master keys decrypted a valid PE (`MZ`) image.
    DecryptionFailed,
    /// Decrypted PE header failed Xbox 360 PowerPC PE validation.
    InvalidPeHeader(&'static str),
    /// Import table contains malformed string table or out-of-range record addresses.
    InvalidImportTable(&'static str),
}

impl fmt::Display for XexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof {
                context,
                needed,
                available,
            } => {
                write!(
                    f,
                    "unexpected EOF reading {context}: needed {needed} bytes, have {available}"
                )
            }
            Self::InvalidMagic(m) => {
                write!(
                    f,
                    "invalid XEX2 magic: {:02X} {:02X} {:02X} {:02X}",
                    m[0], m[1], m[2], m[3]
                )
            }
            Self::InvalidBounds {
                context,
                offset,
                len,
            } => {
                write!(
                    f,
                    "out-of-bounds {context}: offset 0x{offset:X}, len 0x{len:X}"
                )
            }
            Self::MissingOptionalHeader(key) => {
                write!(f, "missing required XEX2 optional header 0x{key:08X}")
            }
            Self::UnsupportedEncryption(v) => write!(f, "unsupported XEX2 encryption type: {v}"),
            Self::UnsupportedCompression(v) => write!(f, "unsupported XEX2 compression type: {v}"),
            Self::LzxFailed { chunk } => write!(f, "LZX chunk {chunk} failed to decompress"),
            Self::UnalignedCiphertext { block_index, len } => {
                write!(
                    f,
                    "basic compression block {block_index} ciphertext length {len} is not a multiple of 16"
                )
            }
            Self::DecryptionFailed => {
                write!(f, "failed to decrypt XEX2 image with retail or devkit keys")
            }
            Self::InvalidPeHeader(msg) => write!(f, "invalid Xbox 360 PE header: {msg}"),
            Self::InvalidImportTable(msg) => write!(f, "invalid XEX2 import table: {msg}"),
        }
    }
}

impl std::error::Error for XexError {}
