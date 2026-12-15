//! The kernel's LZX block decompressor (`LDICreateDecompression` / `LDIDecompress`), as Xenia's
//! `xboxkrnl_ldi.cc`: one context is one LZX stream, each call one block of at most 32 KiB.
//! Kinect Sports reads its XCTD-compressed asset bundles through it (ADR-039).

use std::collections::HashMap;

use lzxd::{Lzxd, WindowSize};

pub const SUCCESS: u32 = 0;
pub const BAD_PARAMETERS: u32 = 2;
pub const FAILED: u32 = 4;
pub const CONFIGURATION: u32 = 5;
/// Largest block a call decompresses (an LZX frame).
pub const FRAME: u32 = 0x8000;

#[derive(Default)]
pub struct Ldi {
    next: u32,
    contexts: HashMap<u32, (WindowSize, Lzxd)>,
}

fn window(size: u32) -> Option<WindowSize> {
    use WindowSize::*;
    [KB32, KB64, KB128, KB256, KB512, MB1, MB2]
        .into_iter()
        .find(|w| *w as u32 == size)
}

impl Ldi {
    /// A new stream for a window of `window_size` bytes (2^15..2^21).
    pub fn create(&mut self, window_size: u32) -> Result<u32, u32> {
        let w = window(window_size).ok_or(CONFIGURATION)?;
        let handle = 0x01D1_0001 + self.next;
        self.next += 1;
        self.contexts.insert(handle, (w, Lzxd::new(w)));
        Ok(handle)
    }

    /// The next `out_len` bytes of the stream from one compressed block.
    pub fn decompress(&mut self, handle: u32, src: &[u8], out_len: u32) -> Result<Vec<u8>, u32> {
        let (_, lzx) = self.contexts.get_mut(&handle).ok_or(BAD_PARAMETERS)?;
        if out_len == 0 || out_len > FRAME {
            return Err(FAILED);
        }
        // Zero padding for the bit reader's look-ahead past the block, as Xenia.
        let mut block = src.to_vec();
        block.resize(src.len() + 16, 0);
        // shortcut: lzxd asserts on some corrupt blocks; catch_unwind keeps a bad block a failure.
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lzx.decompress_next(&block, out_len as usize)
                .map(<[u8]>::to_vec)
        }));
        match out {
            Ok(Ok(v)) => Ok(v),
            _ => Err(FAILED),
        }
    }

    pub fn reset(&mut self, handle: u32) -> u32 {
        match self.contexts.get_mut(&handle) {
            Some((w, lzx)) => {
                *lzx = Lzxd::new(*w);
                SUCCESS
            }
            None => BAD_PARAMETERS,
        }
    }

    pub fn destroy(&mut self, handle: u32) -> u32 {
        if self.contexts.remove(&handle).is_some() {
            SUCCESS
        } else {
            BAD_PARAMETERS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_decompress_in_order_and_reset_restarts_the_stream() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let blocks = lzxc::Encoder::new(lzxc::WindowSize::KB64).encode_stream(&data);
        let mut ldi = Ldi::default();
        assert_eq!(ldi.create(0x1_0001), Err(CONFIGURATION));
        let h = ldi.create(0x1_0000).unwrap();
        let mut out = Vec::new();
        for b in &blocks {
            let len = (data.len() - out.len()).min(FRAME as usize) as u32;
            out.extend(ldi.decompress(h, b, len).unwrap());
        }
        assert_eq!(out, data);
        assert_eq!(ldi.reset(h), SUCCESS);
        assert_eq!(
            ldi.decompress(h, &blocks[0], FRAME).unwrap(),
            data[..FRAME as usize]
        );
        assert_eq!(
            ldi.decompress(h + 1, &blocks[0], FRAME),
            Err(BAD_PARAMETERS)
        );
        assert_eq!(ldi.destroy(h), SUCCESS);
        assert_eq!(ldi.destroy(h), BAD_PARAMETERS);
    }
}
