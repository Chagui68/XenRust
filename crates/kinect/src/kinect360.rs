//! The Kinect for Xbox 360 over USB, without Microsoft's SDK: camera commands, the 640x480
//! depth and colour streams, and the tilt motor and LED. The protocol is OpenKinect's
//! (libfreenect, Apache-2.0: flags.c send_cmd/write_register, cameras.c streams, tilt.c), which
//! Microsoft's own kinectcamera.sys matches: it builds the same "GM" command header.

use std::error::Error;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::usb::{Device, IsoStream};

pub const VID: u16 = 0x045E;
pub const PID_CAMERA: u16 = 0x02AE;
pub const PID_MOTOR: u16 = 0x02B0;
/// Audio devices of the newer Kinects (model 1473 and later 1414 revisions), which move the
/// motor themselves: 0x02AD (1414), 0x02BB and 0x02C3 (1473).
pub const PIDS_AUDIO: [u16; 3] = [0x02AD, 0x02BB, 0x02C3];
pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 480;
/// Raw depth value for "no reading" (shadow, too near, too far, glass).
pub const NO_DEPTH: u16 = 2047;
/// Tilt motor range in degrees.
pub const TILT_MAX: i32 = 31;

type Res<T> = Result<T, Box<dyn Error>>;

/// What to do when the Kinect does not open.
pub const HELP: &str = "connect the Kinect's power adapter, then give its camera (\"Kinect for \
Windows Camera\" or \"Xbox NUI Camera\", 045E:02AE) the WinUSB driver with Zadig: see docs/KINECT_USB.md";

/// Returns whether a Kinect for Xbox 360 camera (`045E:02AE`) is currently present on USB.
pub fn is_sensor_connected() -> bool {
    crate::usb::is_device_present(VID, PID_CAMERA)
}

/// A camera command: 8-byte little-endian header ("GM", length in 16-bit words, command, tag)
/// and its words.
fn command(cmd: u16, tag: u16, words: &[u16]) -> Vec<u8> {
    let mut b = vec![b'G', b'M'];
    for v in [words.len() as u16, cmd, tag]
        .into_iter()
        .chain(words.iter().copied())
    {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// The reply's words, once its header ("RB", matching length, command and tag) checks out.
fn reply(cmd: u16, tag: u16, b: &[u8]) -> Res<Vec<u16>> {
    if b.len() < 8 || &b[..2] != b"RB" {
        return Err(format!("camera reply to {cmd:#x}: bad header {b:02x?}").into());
    }
    let word = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let words: Vec<u16> = (8..b.len() - 1).step_by(2).map(word).collect();
    if word(2) as usize != words.len() || word(4) != cmd || word(6) != tag {
        return Err(format!("camera reply to {cmd:#x} tag {tag}: got {b:02x?}").into());
    }
    Ok(words)
}

/// Turns stream packets into frames (libfreenect stream_process for fixed-length frames).
pub struct Assembler {
    /// 0x70 depth, 0x80 colour: start of frame is flag|1, middle flag|2, end flag|5.
    flag: u8,
    payload: usize,
    pkts_per_frame: usize,
    frame: Vec<u8>,
    synced: bool,
    seq: u8,
    pkt_num: usize,
}

impl Assembler {
    pub fn new(flag: u8, payload: usize, frame_bytes: usize) -> Self {
        Assembler {
            flag,
            payload,
            pkts_per_frame: frame_bytes.div_ceil(payload),
            frame: vec![0; frame_bytes],
            synced: false,
            seq: 0,
            pkt_num: 0,
        }
    }

    /// One packet (12-byte header and payload); a whole frame once its last packet arrives.
    pub fn push(&mut self, pkt: &[u8]) -> Option<&[u8]> {
        if pkt.len() < 12 || &pkt[..2] != b"RB" {
            return None;
        }
        let (flag, seq, data) = (pkt[3], pkt[5], &pkt[12..]);
        let (sof, mof, eof) = (self.flag | 1, self.flag | 2, self.flag | 5);
        if !self.synced {
            if flag != sof {
                return None;
            }
            (self.synced, self.seq, self.pkt_num) = (true, seq, 0);
        }
        let lost = seq.wrapping_sub(self.seq) as usize;
        self.seq = seq.wrapping_add(1);
        if lost > 0 {
            // A few lost packets leave stale bytes in this frame; more, or past its end, resync.
            if lost > 5 || self.pkt_num + lost >= self.pkts_per_frame {
                self.synced = false;
                return None;
            }
            self.pkt_num += lost;
        }
        let last = self.pkts_per_frame - 1;
        let expected = match self.pkt_num {
            0 => sof,
            n if n == last => eof,
            _ => mof,
        };
        if flag != expected || data.len() > self.payload {
            self.synced = false;
            return None;
        }
        let at = self.pkt_num * self.payload;
        let n = data.len().min(self.frame.len() - at);
        self.frame[at..at + n].copy_from_slice(&data[..n]);
        if self.pkt_num == last {
            self.pkt_num = 0;
            // The next frame starts at the next packet.
            self.synced = false;
            return Some(&self.frame);
        }
        self.pkt_num += 1;
        None
    }
}

/// 11-bit big-endian packed depth to one value per pixel (2047: no reading).
pub fn unpack11(raw: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(raw.len() * 8 / 11);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in raw {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        if bits >= 11 {
            bits -= 11;
            out.push(((acc >> bits) & 0x7FF) as u16);
        }
    }
    out
}

/// Raw depth to millimetres, 0 where there is no reading. shortcut: Nicolas Burrus's fit for
/// an average Kinect (about 1 cm at 2 m); read the unit's zero plane (command 0x04) to be exact.
pub fn raw_to_mm(raw: u16) -> u16 {
    let inv = 3.330_949_5 - 0.003_071_101_6 * f32::from(raw);
    if raw >= NO_DEPTH || inv <= 0.0 {
        return 0;
    }
    let mm = 1000.0 / inv;
    if (400.0..8000.0).contains(&mm) {
        mm as u16
    } else {
        0
    }
}

/// GRBG Bayer (rows G R G R / B G B G) to RGB, one colour per 2x2 block: enough for pose.
pub fn bayer_to_rgb(bayer: &[u8], w: usize, h: usize) -> Vec<u8> {
    // Bilinear, full resolution (hands at 2-3 m are a few pixels); edges mirror, which keeps
    // each neighbour's colour.
    let at = |x: isize, y: isize| {
        let m = |v: isize, n: usize| v.abs().min(2 * n as isize - 2 - v) as usize;
        u16::from(bayer[m(y, h) * w + m(x, w)])
    };
    let mut rgb = vec![0u8; w * h * 3];
    for y in 0..h as isize {
        for x in 0..w as isize {
            let c = at(x, y);
            let cross = (at(x - 1, y) + at(x + 1, y) + at(x, y - 1) + at(x, y + 1)) / 4;
            let diag =
                (at(x - 1, y - 1) + at(x + 1, y - 1) + at(x - 1, y + 1) + at(x + 1, y + 1)) / 4;
            let row = (at(x - 1, y) + at(x + 1, y)) / 2;
            let col = (at(x, y - 1) + at(x, y + 1)) / 2;
            let px = match (x % 2, y % 2) {
                (0, 0) => [row, c, col],    // green on a red row
                (1, 0) => [c, cross, diag], // red
                (0, 1) => [diag, cross, c], // blue
                _ => [col, c, row],         // green on a blue row
            };
            let i = (y as usize * w + x as usize) * 3;
            for (o, v) in rgb[i..i + 3].iter_mut().zip(px) {
                *o = v as u8;
            }
        }
    }
    rgb
}

/// The LED colours (libfreenect freenect_led_options).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Led {
    Off = 0,
    Green = 1,
    Red = 2,
    Yellow = 3,
    BlinkGreen = 4,
    BlinkRedYellow = 6,
}

/// The motor's accelerometer and tilt, as read from the device.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotorState {
    /// Acceleration in g, Kinect axes (y up when level).
    pub accel: [f32; 3],
    /// Motor angle in degrees.
    pub tilt_deg: f32,
    /// 0 stopped, 1 at its limit, 4 moving.
    pub status: u8,
}

impl MotorState {
    /// Up in Kinect space (x right, y up, z away) from the accelerometer, roll left out (the
    /// motor only pitches). Measured: tilted 3.5 degrees down, z read -0.067 g = sin(-3.5).
    pub fn up(&self) -> [f32; 3] {
        let [_, y, z] = self.accel;
        let n = y.hypot(z);
        if n < 0.5 {
            return [0.0, 1.0, 0.0]; // no sensible reading: level
        }
        [0.0, y / n, z / n]
    }
}

/// The tilt motor and LED: on the motor device (first Kinects) or through the audio device.
enum Motor {
    Classic(Device),
    Audio(Device, u32),
}

/// Counts per g of the accelerometer (Kionix KXSD9).
const COUNTS_PER_G: f32 = 819.0;

impl Motor {
    fn open(new_model: bool) -> Res<Motor> {
        if new_model {
            for pid in PIDS_AUDIO {
                if let Ok(d) = Device::open(VID, pid) {
                    return Ok(Motor::Audio(d, 0));
                }
            }
        }
        Ok(Motor::Classic(Device::open(VID, PID_MOTOR)?))
    }

    /// One audio-device motor command (tilt.c *_alt): 20-byte command, 12-byte reply.
    fn audio_cmd(
        dev: &Device,
        tag: &mut u32,
        cmd: u32,
        arg1: u32,
        arg2: u32,
        read: Option<&mut [u8]>,
    ) -> Res<()> {
        let mut c = Vec::with_capacity(20);
        for v in [0x0602_2009u32, *tag, arg1, cmd, arg2] {
            c.extend_from_slice(&v.to_le_bytes());
        }
        *tag = tag.wrapping_add(1);
        let len = if read.is_some() { 16 } else { 20 };
        dev.bulk(0x01, &mut c[..len])?;
        if let Some(buf) = read {
            dev.bulk(0x81, buf)?;
        }
        let mut r = [0u8; 512];
        let n = dev.bulk(0x81, &mut r)?;
        let word = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap_or_default());
        if n != 12 || word(0) != 0x0A6F_E000 || word(8) != 0 {
            return Err(format!("motor reply to {cmd:#x}: {:02x?}", &r[..n]).into());
        }
        Ok(())
    }

    fn set_tilt(&mut self, deg: i32) -> Res<()> {
        let deg = deg.clamp(-TILT_MAX, TILT_MAX);
        match self {
            Motor::Classic(d) => {
                d.control(0x40, 0x31, (deg * 2) as i16 as u16, 0, &mut [])?;
            }
            Motor::Audio(d, tag) => Self::audio_cmd(d, tag, 0x803B, 0, deg as u32, None)?,
        }
        Ok(())
    }

    fn set_led(&mut self, led: Led) -> Res<()> {
        match self {
            Motor::Classic(d) => {
                d.control(0x40, 0x06, led as u16, 0, &mut [])?;
            }
            Motor::Audio(d, tag) => {
                let alt = match led {
                    Led::Off => 1,
                    Led::BlinkGreen => 2,
                    Led::Green | Led::Yellow => 3,
                    Led::Red | Led::BlinkRedYellow => 4,
                };
                Self::audio_cmd(d, tag, 0x10, 0, alt, None)?;
            }
        }
        Ok(())
    }

    fn state(&mut self) -> Res<MotorState> {
        match self {
            Motor::Classic(d) => {
                let mut b = [0u8; 10];
                d.control(0xC0, 0x32, 0, 0, &mut b)?;
                let axis =
                    |i: usize| f32::from(i16::from_be_bytes([b[i], b[i + 1]])) / COUNTS_PER_G;
                Ok(MotorState {
                    accel: [axis(2), axis(4), axis(6)],
                    tilt_deg: f32::from(b[8] as i8) / 2.0,
                    status: b[9],
                })
            }
            Motor::Audio(d, tag) => {
                let mut b = [0u8; 256];
                Self::audio_cmd(d, tag, 0x8032, 0x68, 0, Some(&mut b))?;
                let int = |i: usize| {
                    i32::from_le_bytes(b[16 + 4 * i..20 + 4 * i].try_into().unwrap_or_default())
                };
                Ok(MotorState {
                    accel: [0, 1, 2].map(|i| int(i) as f32 / COUNTS_PER_G),
                    tilt_deg: int(3) as f32,
                    status: 0,
                })
            }
        }
    }
}

/// The newest frames of both streams, and when each arrived.
#[derive(Default)]
struct Latest {
    /// Depth in millimetres (0: no reading), 640x480 as the depth camera sees it (not mirrored).
    depth: Option<(Vec<u16>, Instant)>,
    /// RGB 640x480, not mirrored.
    rgb: Option<(Vec<u8>, Instant)>,
}

/// A Kinect for Xbox 360 streaming depth and colour at 30 frames a second.
pub struct Kinect360 {
    cam: Arc<Device>,
    tag: Mutex<u16>,
    latest: Arc<(Mutex<Latest>, Condvar)>,
    motor: Option<Mutex<Motor>>,
    motor_error: Option<String>,
    _depth: Option<IsoStream>,
    _video: Option<IsoStream>,
}

/// 11-bit depth and Bayer frame sizes, and each stream's packet payload (libfreenect
/// DEPTH_PKTSIZE / VIDEO_PKTSIZE less the 12-byte header).
const DEPTH_BYTES: usize = WIDTH * HEIGHT * 11 / 8;
const VIDEO_BYTES: usize = WIDTH * HEIGHT;
const DEPTH_PAYLOAD: usize = 1760 - 12;
const VIDEO_PAYLOAD: usize = 1920 - 12;

impl Kinect360 {
    /// Opens the camera (and the motor when it can), starts depth and colour.
    pub fn open() -> Res<Kinect360> {
        let cam = Arc::new(Device::open(VID, PID_CAMERA).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                format!("Kinect camera: {e}; close kinect-view or the other XenRust")
            }
            _ => format!("Kinect camera: {e}; {HELP}"),
        })?);
        // libfreenect: a camera whose bcdDevice is not 0x010B is a newer model (1473 or K4W).
        let new_model = cam.bcd_device().map(|b| b != 0x010B).unwrap_or(true);
        let (motor, motor_error) = match Motor::open(new_model) {
            Ok(m) => (Some(Mutex::new(m)), None),
            Err(e) => (None, Some(format!("motor unavailable: {e}"))),
        };
        let mut k = Kinect360 {
            cam,
            tag: Mutex::new(0),
            latest: Arc::default(),
            motor,
            motor_error,
            _depth: None,
            _video: None,
        };
        k.start_streams()?;
        if let Some(m) = &k.motor {
            let _ = m
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_led(Led::Green);
        }
        Ok(k)
    }

    /// Sends one camera command and returns the reply's words.
    pub fn send_cmd(&self, cmd: u16, words: &[u16]) -> Res<Vec<u16>> {
        let mut tag = self.tag.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = command(cmd, *tag, words);
        self.cam.control(0x40, 0, 0, 0, &mut out)?;
        let start = Instant::now();
        loop {
            let mut buf = [0u8; 0x200];
            let n = self.cam.control(0xC0, 0, 0, 0, &mut buf)?;
            if n != 0 && n != buf.len() {
                let words = reply(cmd, *tag, &buf[..n])?;
                *tag = tag.wrapping_add(1);
                return Ok(words);
            }
            if start.elapsed() > Duration::from_secs(1) {
                return Err(format!("camera command {cmd:#x}: no reply").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn write_register(&self, reg: u16, value: u16) -> Res<()> {
        self.send_cmd(0x03, &[reg, value]).map(|_| ())
    }

    fn start_streams(&mut self) -> Res<()> {
        let latest = Arc::clone(&self.latest);
        let mut depth = Assembler::new(0x70, DEPTH_PAYLOAD, DEPTH_BYTES);
        // As libfreenect: the stream reads first, then the camera is told to send.
        self._depth = Some(IsoStream::start(Arc::clone(&self.cam), 0x82, move |p| {
            if let Some(frame) = depth.push(p) {
                let mm = unpack11(frame).into_iter().map(raw_to_mm).collect();
                let (m, cv) = &*latest;
                m.lock().unwrap_or_else(|e| e.into_inner()).depth = Some((mm, Instant::now()));
                cv.notify_all();
            }
        })?);
        for (reg, value) in [
            (0x105, 0x00), // projector auto-cycle off
            (0x06, 0x00),  // depth stream off
            (0x12, 0x03),  // 11-bit
            (0x13, 0x01),  // 640x480
            (0x14, 0x1e),  // 30 fps
            (0x06, 0x02),  // depth stream on
            (0x17, 0x00),  // no mirroring
        ] {
            self.write_register(reg, value)?;
        }
        let latest = Arc::clone(&self.latest);
        let mut video = Assembler::new(0x80, VIDEO_PAYLOAD, VIDEO_BYTES);
        self._video = Some(IsoStream::start(Arc::clone(&self.cam), 0x81, move |p| {
            if let Some(frame) = video.push(p) {
                let rgb = bayer_to_rgb(frame, WIDTH, HEIGHT);
                let (m, cv) = &*latest;
                m.lock().unwrap_or_else(|e| e.into_inner()).rgb = Some((rgb, Instant::now()));
                cv.notify_all();
            }
        })?);
        for (reg, value) in [
            // Off first: a run that ended without closing the Kinect leaves it sending, and a
            // camera told to start while it already sends sends nothing.
            (0x05, 0x00), // colour stream off
            (0x0c, 0x00), // Bayer
            (0x0d, 0x01), // 640x480
            (0x0e, 0x1e), // 30 fps
            (0x05, 0x01), // colour stream on
            (0x47, 0x00), // no mirroring
        ] {
            self.write_register(reg, value)?;
        }
        Ok(())
    }

    /// Waits up to `timeout` for a colour frame newer than `after`, and returns it with the
    /// newest depth frame (None until the first one).
    pub fn next(
        &self,
        after: Option<Instant>,
        timeout: Duration,
    ) -> Res<(Vec<u8>, Instant, Option<Vec<u16>>)> {
        let (m, cv) = &*self.latest;
        let guard = m.lock().unwrap_or_else(|e| e.into_inner());
        let (l, _) = cv
            .wait_timeout_while(guard, timeout, |l| match (&l.rgb, after) {
                (None, _) => true,
                (Some((_, t)), Some(a)) => *t <= a,
                _ => false,
            })
            .unwrap_or_else(|e| e.into_inner());
        let Some((rgb, t)) = &l.rgb else {
            return Err("Kinect sends no colour frames".into());
        };
        if after.is_some_and(|a| *t <= a) {
            return Err("Kinect stopped sending colour frames".into());
        }
        Ok((rgb.clone(), *t, l.depth.as_ref().map(|d| d.0.clone())))
    }

    /// Why the motor is not available, if it is not.
    pub fn motor_error(&self) -> Option<&str> {
        self.motor_error.as_deref()
    }

    fn with_motor<T>(&self, f: impl FnOnce(&mut Motor) -> Res<T>) -> Res<T> {
        let m = self
            .motor
            .as_ref()
            .ok_or_else(|| self.motor_error.clone().unwrap_or_default())?;
        f(&mut m.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Tilts the sensor to `deg` (clamped to +-31). The motor is weak: at most one move a second.
    pub fn set_tilt(&self, deg: i32) -> Res<()> {
        self.with_motor(|m| m.set_tilt(deg))
    }

    pub fn set_led(&self, led: Led) -> Res<()> {
        self.with_motor(|m| m.set_led(led))
    }

    pub fn motor_state(&self) -> Res<MotorState> {
        self.with_motor(Motor::state)
    }
}

impl Drop for Kinect360 {
    fn drop(&mut self) {
        let _ = self.write_register(0x05, 0x00);
        let _ = self.write_register(0x06, 0x00);
        if let Some(m) = &self.motor {
            let _ = m
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_led(Led::BlinkGreen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_header_is_gm_words_cmd_tag() {
        assert_eq!(
            command(0x03, 7, &[0x105, 0]),
            [b'G', b'M', 2, 0, 3, 0, 7, 0, 0x05, 0x01, 0, 0]
        );
    }

    #[test]
    fn reply_checks_magic_length_command_and_tag() {
        let ok = [b'R', b'B', 1, 0, 3, 0, 7, 0, 0, 0];
        assert_eq!(reply(3, 7, &ok).unwrap(), vec![0]);
        assert!(reply(3, 8, &ok).is_err(), "tag");
        assert!(reply(2, 7, &ok).is_err(), "command");
        assert!(reply(3, 7, &ok[..8]).is_err(), "length");
        assert!(reply(3, 7, b"GM\x01\0\x03\0\x07\0\0\0").is_err(), "magic");
    }

    fn pkt(flag: u8, seq: u8, data: &[u8]) -> Vec<u8> {
        let mut p = vec![b'R', b'B', 0, flag, 0, seq, 0, 0, 0, 0, 0, 0];
        p.extend_from_slice(data);
        p
    }

    #[test]
    fn assembler_builds_a_frame_from_start_middle_end_packets() {
        let mut a = Assembler::new(0x70, 4, 10); // 3 packets: 4 + 4 + 2 bytes
        assert!(
            a.push(&pkt(0x72, 0, &[9; 4])).is_none(),
            "waits for a start"
        );
        assert!(a.push(&pkt(0x71, 1, &[1; 4])).is_none());
        assert!(a.push(&pkt(0x72, 2, &[2; 4])).is_none());
        assert_eq!(
            a.push(&pkt(0x75, 3, &[3, 3])).unwrap(),
            &[1, 1, 1, 1, 2, 2, 2, 2, 3, 3]
        );
        assert!(
            a.push(&pkt(0x71, 4, &[5; 4])).is_none(),
            "next frame starts"
        );
    }

    #[test]
    fn assembler_skips_a_lost_packet_and_resyncs_on_wrong_flags() {
        let mut a = Assembler::new(0x80, 2, 8); // 4 packets
        a.push(&pkt(0x81, 250, &[1, 1]));
        // Packet 251 lost: 252 lands in slot 2.
        assert!(a.push(&pkt(0x82, 252, &[3, 3])).is_none());
        assert_eq!(
            a.push(&pkt(0x85, 253, &[4, 4])).unwrap(),
            &[1, 1, 0, 0, 3, 3, 4, 4]
        );
        a.push(&pkt(0x81, 0, &[1, 1]));
        assert!(a.push(&pkt(0x85, 1, &[2, 2])).is_none(), "end too early");
        assert!(
            a.push(&pkt(0x82, 2, &[2, 2])).is_none(),
            "out of sync until a start"
        );
    }

    #[test]
    fn unpack11_reads_big_endian_11_bit_values() {
        // 2047, 0, 1, 1024 packed MSB first (+4 pad bits).
        let bits = ["11111111111", "00000000000", "00000000001", "10000000000"].concat();
        let mut raw = vec![];
        for chunk in bits.as_bytes().chunks(8) {
            let s: String = chunk.iter().map(|&c| c as char).collect();
            raw.push(u8::from_str_radix(&format!("{s:0<8}"), 2).unwrap());
        }
        assert_eq!(&unpack11(&raw)[..4], &[2047, 0, 1, 1024]);
        assert_eq!(unpack11(&vec![0; DEPTH_BYTES]).len(), WIDTH * HEIGHT);
    }

    #[test]
    fn raw_depth_maps_to_millimetres_in_range() {
        assert_eq!(raw_to_mm(NO_DEPTH), 0);
        assert_eq!(raw_to_mm(0), 0, "nearer than 40 cm");
        let (a, b) = (raw_to_mm(700), raw_to_mm(900));
        assert!((750..900).contains(&a), "{a} mm");
        assert!((1700..1850).contains(&b), "{b} mm");
        assert!(raw_to_mm(1000) > b, "grows with raw");
    }

    #[test]
    fn bayer_grbg_of_one_colour_is_that_colour_everywhere() {
        // Rows G R G R / B G B G of a flat (200, 100, 50) surface, edges included.
        let (w, h) = (6, 4);
        let bayer: Vec<u8> = (0..w * h)
            .map(|i| match (i % w % 2, i / w % 2) {
                (1, 0) => 200,
                (0, 1) => 50,
                _ => 100,
            })
            .collect();
        let rgb = bayer_to_rgb(&bayer, w, h);
        assert!(rgb.chunks(3).all(|p| p == [200, 100, 50]), "{rgb:?}");
    }

    /// Needs the motor device on WinUSB: reads the accelerometer, levels the sensor, LED green.
    /// `cargo test -p xenrust-kinect -- --ignored motor_live --nocapture`
    #[test]
    #[ignore]
    fn motor_live() {
        let mut m = Motor::open(false).unwrap();
        println!("before: {:?}", m.state());
        m.set_tilt(0).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        let s = m.state().unwrap();
        println!("after tilt 0: {s:?}");
        m.set_led(Led::Green).unwrap();
        assert!(s.tilt_deg.abs() <= 1.5, "{s:?}");
    }

    /// Needs a Kinect on WinUSB: 3 s of streams, motor state, LED.
    /// `cargo test -p xenrust-kinect -- --ignored kinect360_live --nocapture`
    #[test]
    #[ignore]
    fn kinect360_live() {
        let k = Kinect360::open().unwrap();
        println!("motor: {:?} {:?}", k.motor_state(), k.motor_error());
        let (mut last, mut frames, mut with_depth) = (None, 0, 0);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            let (_, t, d) = k.next(last, Duration::from_secs(1)).unwrap();
            last = Some(t);
            frames += 1;
            if let Some(d) = d {
                with_depth += 1;
                let valid = d.iter().filter(|&&v| v != 0).count();
                if frames % 30 == 0 {
                    println!(
                        "depth: {}% valid, centre {} mm",
                        valid * 100 / d.len(),
                        d[240 * 640 + 320]
                    );
                }
                if frames == 60 {
                    // Coarse map, one character per 40x40 pixels: metres (0-7), '.' no reading.
                    for y in (20..HEIGHT).step_by(40) {
                        let row: String = (20..WIDTH)
                            .step_by(40)
                            .map(|x| match d[y * WIDTH + x] {
                                0 => '.',
                                mm => char::from(b'0' + (mm / 1000).min(9) as u8),
                            })
                            .collect();
                        println!("  {row}");
                    }
                }
            }
        }
        println!("{frames} colour frames, {with_depth} with depth");
        assert!(frames > 60 && with_depth > 0);
    }
}
