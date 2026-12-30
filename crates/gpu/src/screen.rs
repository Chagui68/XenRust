//! Shows each picture as soon as the host GPU is done with it. The command processor goes on with
//! the next one meanwhile, so it can't wait for that itself, and by the next swap the picture has
//! been ready for most of a frame.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

/// Gets a picture: the number of its swap, its size and its RGBA.
pub type Show = Box<dyn Fn(u64, u32, u32, Vec<u8>) + Send>;

/// How often to look whether the host GPU is done. Waiting for it instead would hold a lock that
/// other threads need to let go of textures.
const LOOK: Duration = Duration::from_micros(500);

/// A picture on its way: `buf` is mapped for reading once the host GPU has written it.
pub struct Picture {
    pub index: u64,
    pub buf: wgpu::Buffer,
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub row: u32,
    pub mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl Picture {
    fn rgba(&self) -> Option<Vec<u8>> {
        let mapped = self.buf.slice(..).get_mapped_range().ok()?;
        let line = self.width as usize * 4;
        let mut rgba = Vec::with_capacity(line * self.height as usize);
        for row in mapped.chunks(self.row as usize).take(self.height as usize) {
            rgba.extend_from_slice(&row[..line]);
        }
        for p in rgba.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        Some(rgba)
    }
}

pub struct Screen {
    pictures: Sender<Picture>,
    /// Buffers of pictures that have been shown.
    back: Receiver<wgpu::Buffer>,
    spare: Vec<wgpu::Buffer>,
    on_their_way: usize,
}

impl Screen {
    pub fn new(device: wgpu::Device, show: Show) -> Self {
        let (pictures, work) = channel::<Picture>();
        let (used, back) = channel();
        let run = move || {
            for picture in work {
                let ready = loop {
                    let _ = device.poll(wgpu::PollType::Poll);
                    match picture.mapped.try_recv() {
                        Ok(mapped) => break mapped.is_ok(),
                        Err(TryRecvError::Empty) => std::thread::sleep(LOOK),
                        Err(TryRecvError::Disconnected) => break false,
                    }
                };
                let rgba = if ready { picture.rgba() } else { None };
                picture.buf.unmap();
                // Before it is shown: the command processor may be waiting for the buffer.
                let _ = used.send(picture.buf);
                if let Some(rgba) = rgba {
                    show(picture.index, picture.width, picture.height, rgba);
                }
            }
        };
        std::thread::Builder::new()
            .name("xenrust-screen".into())
            .spawn(run)
            .expect("spawn the screen thread");
        Self {
            pictures,
            back,
            spare: Vec::new(),
            on_their_way: 0,
        }
    }

    /// A buffer of `size` bytes for the next picture.
    pub fn buffer(&mut self, device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        self.spare.retain(|b| b.size() == size);
        self.spare.pop().unwrap_or_else(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("xenos swap staging"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        })
    }

    /// Sends `picture` on its way and waits until the one before it has been read: the command
    /// processor must not run further ahead of the host GPU than that.
    pub fn show(&mut self, picture: Picture) {
        if self.pictures.send(picture).is_ok() {
            self.on_their_way += 1;
        }
        while self.on_their_way > 1
            && let Ok(buf) = self.back.recv()
        {
            self.on_their_way -= 1;
            self.spare.push(buf);
        }
    }
}
