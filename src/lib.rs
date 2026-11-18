//! Astro Command Center (ACC) control protocol over /dev/hidraw.
//!
//! The MixAmp Pro TR (USB 9886:0038) exposes one vendor HID interface (interface 6,
//! usage page 0xFF32 / usage 0x74) with report ID 0x02 in both directions, 63 data bytes.
//! The same protocol is spoken by the A50 Gen 4 base station; command codes come from
//! the MIT-licensed eh-fifty project (github.com/tdryer/eh-fifty) and HeadsetControl's
//! A50 Gen 4 driver.
//!
//!   Request: 02 CMD [LEN PAYLOAD...]  zero-padded to 64 bytes
//!   Reply:   02 STATUS LEN PAYLOAD... STATUS 2 = OK with data, 0 = accepted,
//!            1 = error (PAYLOAD[4..] = NUL-terminated name, e.g. HID_ERROR_...).
//!   LEN in replies is not trusted (firmware sometimes gets it wrong).
//!
//! Every setter changes the *active* value only; `save()` copies the active values to
//! the saved (flash) ones, like "Save to device" in ACC.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const VENDOR: u16 = 0x9886;
const REPORT_ID: u8 = 0x02;
const FRAME: usize = 64;
const O_NONBLOCK: i32 = 0o4000; // Linux value on x86_64 and aarch64
/// The vendor collection's report descriptor starts with Usage Page 0xFF32, Usage 0x74.
const DESCRIPTOR_PREFIX: [u8; 5] = [0x06, 0x32, 0xff, 0x09, 0x74];

pub const EQ_PRESETS: std::ops::RangeInclusive<u8> = 1..=3;
pub const EQ_BANDS: usize = 5;
pub const GAIN_MIN: i8 = -7;
pub const GAIN_MAX: i8 = 7;
const GAIN_OFFSET: i16 = 12;
pub const FREQ_MIN: u16 = 80;
pub const FREQ_MAX: u16 = 15_000;
/// Peaking band width as a multiple of the centre frequency, ×4096 (0.1 .. 3.0 octave-ish).
pub const BW_MIN: u16 = 409;
pub const BW_MAX: u16 = 12_288;

mod cmd {
    pub const DEVICE_INFO: u8 = 0x03;
    pub const FIRMWARE_MINOR: u8 = 0x55;
    pub const SAVE: u8 = 0x61;
    pub const SET_SLIDER: u8 = 0x62;
    pub const SET_GAIN: u8 = 0x63;
    pub const SET_NOISE_GATE: u8 = 0x64;
    pub const SET_PRESET: u8 = 0x67;
    pub const GET_SLIDER: u8 = 0x68;
    pub const GET_GAIN: u8 = 0x69;
    pub const GET_NOISE_GATE: u8 = 0x6A;
    pub const GET_PRESET: u8 = 0x6C;
    pub const SET_NAME: u8 = 0x6D;
    pub const GET_NAME: u8 = 0x6E;
    pub const SET_BAND: u8 = 0x6F;
    pub const GET_BAND: u8 = 0x70;
    pub const SET_MIC_EQ: u8 = 0x71;
    pub const GET_BALANCE: u8 = 0x72;
    pub const SET_DEFAULT_BALANCE: u8 = 0x73;
    pub const GET_DEFAULT_BALANCE: u8 = 0x77;
    pub const GET_MIC_EQ: u8 = 0x7B;
}

#[derive(Debug)]
pub enum Error {
    NotFound,
    Io(String),
    Timeout(u8),
    /// The device rejected the request, with its error name.
    Device(String),
    Protocol(String),
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::NotFound => write!(f, "no Astro MixAmp found (is it plugged in and switched to PC mode?)"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Timeout(c) => write!(f, "no reply to command 0x{c:02x}"),
            Error::Device(e) => write!(f, "device error: {e}"),
            Error::Protocol(e) => write!(f, "unexpected reply: {e}"),
            Error::Invalid(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slider {
    StreamMic = 0,
    StreamChat = 1,
    StreamGame = 2,
    StreamAux = 3,
    Mic = 4,
    Sidetone = 5,
}

impl Slider {
    pub const ALL: [Slider; 6] = [
        Slider::Mic,
        Slider::Sidetone,
        Slider::StreamMic,
        Slider::StreamChat,
        Slider::StreamGame,
        Slider::StreamAux,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Slider::Mic => "Mic level",
            Slider::Sidetone => "Sidetone",
            Slider::StreamMic => "Stream mix: mic",
            Slider::StreamChat => "Stream mix: voice",
            Slider::StreamGame => "Stream mix: game",
            Slider::StreamAux => "Stream mix: aux",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseGate {
    Streaming = 0,
    Night = 1,
    Home = 2,
    Tournament = 3,
}

impl NoiseGate {
    pub const ALL: [NoiseGate; 4] = [NoiseGate::Streaming, NoiseGate::Night, NoiseGate::Home, NoiseGate::Tournament];
    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|m| *m as u8 == v)
    }
    pub fn label(self) -> &'static str {
        match self {
            NoiseGate::Streaming => "Streaming (gate off)",
            NoiseGate::Night => "Night",
            NoiseGate::Home => "Home",
            NoiseGate::Tournament => "Tournament (strongest)",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            NoiseGate::Streaming => "streaming",
            NoiseGate::Night => "night",
            NoiseGate::Home => "home",
            NoiseGate::Tournament => "tournament",
        }
    }
}

/// A value the device keeps twice: the one in use and the one stored in flash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pair<T> {
    pub active: T,
    pub saved: T,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Band {
    pub freq: u16,
    /// 0 for the two shelf bands (1 and 5), else BW_MIN..=BW_MAX.
    pub bandwidth: u16,
}

impl Band {
    /// Q factor of a peaking band (bandwidth field = 4096 / Q).
    pub fn q(&self) -> Option<f32> {
        (self.bandwidth > 0).then(|| 4096.0 / self.bandwidth as f32)
    }
}

pub fn q_to_bandwidth(q: f32) -> u16 {
    ((4096.0 / q).round() as i64).clamp(BW_MIN as i64, BW_MAX as i64) as u16
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    /// Firmware build time (y, mo, d, h, mi, s) in an unknown time zone.
    pub build: (u16, u8, u8, u8, u8, u8),
    pub firmware: String,
}

/// Finds the MixAmp's control hidraw node: vendor 9886 with the ACC vendor collection.
pub fn find() -> Option<PathBuf> {
    let mut nodes: Vec<_> = fs::read_dir("/sys/class/hidraw").ok()?.flatten().collect();
    nodes.sort_by_key(|e| e.file_name());
    nodes.into_iter().find_map(|e| {
        let dev = e.path().join("device");
        let uevent = fs::read_to_string(dev.join("uevent")).ok()?;
        let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
        // HID_ID=0003:00009886:00000038
        let vendor = id.split(':').nth(1)?;
        if u32::from_str_radix(vendor, 16).ok()? != VENDOR as u32 {
            return None;
        }
        let desc = fs::read(dev.join("report_descriptor")).ok()?;
        desc.starts_with(&DESCRIPTOR_PREFIX).then(|| Path::new("/dev").join(e.file_name()))
    })
}

/// The product name the kernel reports for a hidraw node (e.g. "Astro Gaming Astro MixAmp Pro").
pub fn product_name(node: &Path) -> Option<String> {
    let name = node.file_name()?;
    let uevent = fs::read_to_string(Path::new("/sys/class/hidraw").join(name).join("device/uevent")).ok()?;
    uevent.lines().find_map(|l| l.strip_prefix("HID_NAME=")).map(str::to_owned)
}

pub struct MixAmp {
    file: File,
    pub path: PathBuf,
    /// Print every frame to stderr.
    pub verbose: bool,
}

impl MixAmp {
    pub fn open_default() -> Result<Self> {
        Self::open(&find().ok_or(Error::NotFound)?)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
            .map_err(|e| {
                let hint = if e.kind() == ErrorKind::PermissionDenied {
                    " (no access: the udev rule that gives the logged-in user the MixAmp's hidraw node is missing)"
                } else {
                    ""
                };
                Error::Io(format!("can't open {}: {e}{hint}", path.display()))
            })?;
        Ok(MixAmp { file, path: path.to_owned(), verbose: false })
    }

    /// Sends one request and returns the reply payload (status OK or accepted).
    pub fn request(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() > FRAME - 3 {
            return Err(Error::Invalid("payload too long".into()));
        }
        let mut buf = [0u8; FRAME];
        while self.file.read(&mut buf).is_ok() {} // drop anything stale

        let mut frame = [0u8; FRAME];
        frame[0] = REPORT_ID;
        frame[1] = command;
        if !payload.is_empty() {
            frame[2] = payload.len() as u8;
            frame[3..3 + payload.len()].copy_from_slice(payload);
        }
        if self.verbose {
            eprintln!("> {}", hex(&frame[..3 + payload.len()]));
        }
        self.file.write_all(&frame).map_err(|e| Error::Io(format!("write: {e}")))?;

        // Saving to flash can take over two seconds.
        let timeout = if command == cmd::SAVE { 4000 } else { 1500 };
        let deadline = Instant::now() + Duration::from_millis(timeout);
        loop {
            match self.file.read(&mut buf) {
                Ok(n) if n >= 3 && buf[0] == REPORT_ID => {
                    if self.verbose {
                        eprintln!("< {}", hex(&buf[..n.min(3 + buf[2] as usize + 4).min(n)]));
                    }
                    let len = (buf[2] as usize).min(n - 3);
                    let data = buf[3..3 + len].to_vec();
                    return match buf[1] {
                        0x00 | 0x02 => Ok(data),
                        0x01 => {
                            let name: String = buf[3 + 4.min(n - 3)..n]
                                .iter()
                                .take_while(|&&c| c != 0)
                                .map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { '?' })
                                .collect();
                            Err(Error::Device(if name.is_empty() { format!("code 0x{:02x}", buf[3]) } else { name }))
                        }
                        s => Err(Error::Protocol(format!("status 0x{s:02x}"))),
                    };
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(Error::Io(format!("read: {e}"))),
            }
            if Instant::now() > deadline {
                return Err(Error::Timeout(command));
            }
            sleep(Duration::from_millis(5));
        }
    }

    fn expect(&mut self, command: u8, payload: &[u8], min_len: usize) -> Result<Vec<u8>> {
        let r = self.request(command, payload)?;
        if r.len() < min_len {
            return Err(Error::Protocol(format!(
                "command 0x{command:02x}: {} bytes, wanted {min_len} ({})",
                r.len(),
                hex(&r)
            )));
        }
        Ok(r)
    }

    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let r = self.expect(cmd::DEVICE_INFO, &[], 15)?;
        let le16 = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
        let firmware = if r.len() >= 25 {
            let major = u32::from_le_bytes([r[21], r[22], r[23], r[24]]);
            match self.request(cmd::FIRMWARE_MINOR, &[]) {
                Ok(m) if !m.is_empty() => format!("{major}.{}", m[0]),
                _ => format!("{major}"),
            }
        } else {
            "unknown".into()
        };
        Ok(DeviceInfo {
            vendor_id: le16(4),
            product_id: le16(6),
            build: (le16(8), r[10], r[11], r[12], r[13], r[14]),
            firmware,
        })
    }

    pub fn active_preset(&mut self) -> Result<u8> {
        let r = self.expect(cmd::GET_PRESET, &[], 1)?;
        Ok(r[0])
    }

    pub fn set_active_preset(&mut self, preset: u8) -> Result<()> {
        check_preset(preset)?;
        self.request(cmd::SET_PRESET, &[preset])?;
        // The read-back lags the ack by a few hundred ms on the A50; wait until it agrees.
        for _ in 0..10 {
            if self.active_preset()? == preset {
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
        Err(Error::Protocol("preset change was not confirmed".into()))
    }

    pub fn preset_name(&mut self, preset: u8, saved: bool) -> Result<String> {
        check_preset(preset)?;
        let r = self.expect(cmd::GET_NAME, &[preset, saved as u8], 2)?;
        Ok(String::from_utf8_lossy(&r[2..].iter().copied().take_while(|&c| c != 0).collect::<Vec<_>>()).into_owned())
    }

    pub fn set_preset_name(&mut self, preset: u8, name: &str) -> Result<()> {
        check_preset(preset)?;
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        if bytes.len() > 40 {
            return Err(Error::Invalid("name too long".into()));
        }
        let mut payload = vec![preset, bytes.len() as u8];
        payload.extend(bytes);
        self.request(cmd::SET_NAME, &payload)?;
        Ok(())
    }

    pub fn gains(&mut self, preset: u8) -> Result<Pair<[i8; EQ_BANDS]>> {
        check_preset(preset)?;
        let r = self.expect(cmd::GET_GAIN, &[preset], 12)?;
        let g = |i: usize| (r[i] as i16 - GAIN_OFFSET) as i8;
        Ok(Pair {
            active: std::array::from_fn(|i| g(2 + i)),
            saved: std::array::from_fn(|i| g(7 + i)),
        })
    }

    pub fn set_gains(&mut self, preset: u8, gains: [i8; EQ_BANDS]) -> Result<()> {
        check_preset(preset)?;
        if let Some(g) = gains.iter().find(|g| !(GAIN_MIN..=GAIN_MAX).contains(g)) {
            return Err(Error::Invalid(format!("gain {g} dB is outside {GAIN_MIN}..{GAIN_MAX} dB")));
        }
        let mut payload = vec![preset];
        payload.extend(gains.iter().map(|&g| (g as i16 + GAIN_OFFSET) as u8));
        self.request(cmd::SET_GAIN, &payload)?;
        Ok(())
    }

    /// Band 1..=5 of a preset.
    pub fn band(&mut self, preset: u8, band: u8) -> Result<Pair<Band>> {
        check_preset(preset)?;
        check_band(band)?;
        let r = self.expect(cmd::GET_BAND, &[preset, band], 11)?;
        let le16 = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
        Ok(Pair {
            active: Band { bandwidth: le16(3), freq: le16(7) },
            saved: Band { bandwidth: le16(5), freq: le16(9) },
        })
    }

    pub fn set_band(&mut self, preset: u8, band: u8, b: Band) -> Result<()> {
        check_preset(preset)?;
        check_band(band)?;
        if !(FREQ_MIN..=FREQ_MAX).contains(&b.freq) {
            return Err(Error::Invalid(format!("frequency must be {FREQ_MIN}..{FREQ_MAX} Hz")));
        }
        let shelf = band == 1 || band == EQ_BANDS as u8;
        let bw = if shelf { 0 } else { b.bandwidth.clamp(BW_MIN, BW_MAX) };
        let [b0, b1] = bw.to_le_bytes();
        let [f0, f1] = b.freq.to_le_bytes();
        self.request(cmd::SET_BAND, &[preset, band, b0, b1, f0, f1])?;
        Ok(())
    }

    pub fn slider(&mut self, s: Slider) -> Result<Pair<u8>> {
        let r = self.expect(cmd::GET_SLIDER, &[s as u8], 4)?;
        if r[1] != s as u8 {
            return Err(Error::Protocol("slider reply for another slider".into()));
        }
        Ok(Pair { active: r[2], saved: r[3] })
    }

    pub fn set_slider(&mut self, s: Slider, percent: u8) -> Result<()> {
        if percent > 100 {
            return Err(Error::Invalid("value must be 0..100".into()));
        }
        self.request(cmd::SET_SLIDER, &[s as u8, percent])?;
        Ok(())
    }

    pub fn noise_gate(&mut self) -> Result<Pair<u8>> {
        let r = self.expect(cmd::GET_NOISE_GATE, &[], 3)?;
        Ok(Pair { active: r[1], saved: r[2] })
    }

    pub fn set_noise_gate(&mut self, mode: NoiseGate) -> Result<()> {
        self.request(cmd::SET_NOISE_GATE, &[mode as u8])?;
        Ok(())
    }

    pub fn mic_eq(&mut self, saved: bool) -> Result<u8> {
        Ok(self.expect(cmd::GET_MIC_EQ, &[saved as u8], 1)?[0])
    }

    pub fn set_mic_eq(&mut self, v: u8) -> Result<()> {
        if v > 2 {
            return Err(Error::Invalid("mic EQ is 0, 1 or 2".into()));
        }
        self.request(cmd::SET_MIC_EQ, &[v])?;
        Ok(())
    }

    /// Live game/voice balance from the knob: 0 = all game .. 255 = all voice.
    pub fn balance(&mut self) -> Result<u8> {
        Ok(self.expect(cmd::GET_BALANCE, &[], 1)?[0])
    }

    pub fn default_balance(&mut self, saved: bool) -> Result<u8> {
        Ok(self.expect(cmd::GET_DEFAULT_BALANCE, &[saved as u8], 1)?[0])
    }

    pub fn set_default_balance(&mut self, v: u8) -> Result<()> {
        self.request(cmd::SET_DEFAULT_BALANCE, &[v])?;
        Ok(())
    }

    /// Stores every active value in flash so it survives a power cycle.
    pub fn save(&mut self) -> Result<()> {
        self.request(cmd::SAVE, &[])?;
        Ok(())
    }
}

fn check_preset(p: u8) -> Result<()> {
    if EQ_PRESETS.contains(&p) {
        Ok(())
    } else {
        Err(Error::Invalid("preset must be 1, 2 or 3".into()))
    }
}

fn check_band(b: u8) -> Result<()> {
    if (1..=EQ_BANDS as u8).contains(&b) {
        Ok(())
    } else {
        Err(Error::Invalid("band must be 1..5".into()))
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q_roundtrip() {
        assert_eq!(q_to_bandwidth(1.0), 4096);
        assert_eq!(q_to_bandwidth(100.0), BW_MIN);
        assert_eq!(q_to_bandwidth(0.01), BW_MAX);
        let b = Band { freq: 1000, bandwidth: 2048 };
        assert_eq!(b.q(), Some(2.0));
    }

    #[test]
    fn noise_gate_codes() {
        for m in NoiseGate::ALL {
            assert_eq!(NoiseGate::from_u8(m as u8), Some(m));
        }
        assert_eq!(NoiseGate::from_u8(9), None);
    }
}
