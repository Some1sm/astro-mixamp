//! Astro MixAmp Pro TR control protocol over /dev/hidraw.
//!
//! The MixAmp Pro TR (USB 9886:0038, "Iapetus" inside Astro Command Center) has one vendor
//! HID interface (interface 6, usage page 0xFF32 / usage 0x74), report ID 0x02 both ways,
//! 64-byte frames. The framing is the one Astro uses on its other ACC devices (A50 Gen 4,
//! see github.com/tdryer/eh-fifty), but the MixAmp's command numbers are its own. They come
//! from reading ACC 's MixAmp code (AstroMixAmpProIapetus and its sub-devices) and were checked
//! against the device.
//!
//!   Request: 02 CMD LEN PAYLOAD...   zero-padded to 64 bytes
//!            (ACC puts a 2-bit sequence counter in LEN's top bits; the MixAmp accepts 0)
//!   Reply:   02 STATUS LEN DATA...   STATUS 2 = OK, 0 = accepted, 1 = error, whose DATA[4..]
//!            is a NUL-terminated name such as HID_ERROR_UNHANDLED_PACKET.
//!            DATA starts with the command byte echoed back.
//!
//! Every write changes the *active* value only; `save()` (ACC calls it "sync") stores the
//! active values in flash.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const VENDOR: u16 = 0x9886;
pub const PRODUCT: u16 = 0x0038;
const REPORT_ID: u8 = 0x02;
const FRAME: usize = 64;
const O_NONBLOCK: i32 = 0o4000; // Linux value on x86_64 and aarch64
/// The vendor collection's report descriptor starts with Usage Page 0xFF32, Usage 0x74.
const DESCRIPTOR_PREFIX: [u8; 5] = [0x06, 0x32, 0xff, 0x09, 0x74];

/// EQ presets are numbered 0..=3 on the wire; this crate shows them as 1..=4 to people.
pub const EQ_PRESETS: u8 = 4;
pub const EQ_BANDS: usize = 5;
pub const GAIN_MIN: i8 = -7;
pub const GAIN_MAX: i8 = 7;
const GAIN_OFFSET: i16 = 12;
pub const FREQ_MIN: u16 = 80;
pub const FREQ_MAX: u16 = 15_000;
/// Peaking band width as a multiple of the centre frequency, ×4096 (0.1 .. 3.0).
pub const BW_MIN: u16 = 409;
pub const BW_MAX: u16 = 12_288;
pub const NAME_MAX: usize = 30;

mod cmd {
    pub const DEVICE_INFO: u8 = 0x03;
    pub const SAVE: u8 = 0xA1;
    pub const SET_SLIDER: u8 = 0xA2;
    pub const SET_GAINS: u8 = 0xA3;
    pub const SET_NOISE_GATE: u8 = 0xA4;
    pub const SET_PRESET: u8 = 0xA7;
    pub const GET_SLIDER: u8 = 0xA8;
    pub const GET_GAINS: u8 = 0xA9;
    pub const GET_NOISE_GATE: u8 = 0xAA;
    pub const GET_EQ_DEFAULT_MODE: u8 = 0xAB;
    pub const GET_PRESET: u8 = 0xAC;
    pub const SET_NAME: u8 = 0xAD;
    pub const GET_NAME: u8 = 0xAE;
    pub const SET_BAND: u8 = 0xAF;
    pub const GET_BAND: u8 = 0xB0;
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
            Error::NotFound => write!(f, "no Astro MixAmp Pro TR found (is it plugged in?)"),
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
    StreamMic = 1,
    StreamChat = 3,
    StreamGame = 5,
    StreamAux = 7,
    Mic = 8,
    Sidetone = 9,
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

/// The MixAmp's noise gate takes a 10-byte parameter block. ACC offers four named
/// settings, each a fixed block (from ACC's MixAmp code).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseGate {
    Streaming = 0,
    Night = 1,
    Home = 2,
    Tournament = 3,
}

pub type GateParams = [u8; 10];

impl NoiseGate {
    pub const ALL: [NoiseGate; 4] = [NoiseGate::Streaming, NoiseGate::Night, NoiseGate::Home, NoiseGate::Tournament];

    pub fn params(self) -> GateParams {
        match self {
            NoiseGate::Streaming => [0x32, 0x01, 0xe4, 0x08, 0x90, 0x0f, 0xc6, 0x00, 0x2a, 0x00],
            NoiseGate::Night => [0x32, 0x01, 0xe4, 0x08, 0x90, 0x07, 0xc6, 0x00, 0x67, 0x00],
            NoiseGate::Home => [0x32, 0x01, 0xe4, 0x08, 0x90, 0x0f, 0xc6, 0x00, 0x0a, 0x00],
            NoiseGate::Tournament => [0x22, 0x01, 0x04, 0x09, 0x90, 0x0f, 0xc6, 0x00, 0xca, 0x00],
        }
    }

    pub fn from_params(p: &GateParams) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.params() == *p)
    }

    pub fn label(self) -> &'static str {
        match self {
            NoiseGate::Streaming => "Streaming",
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
    /// Bandwidth as ACC shows it (a multiple of the centre frequency), None for shelves.
    pub fn width(&self) -> Option<f32> {
        (self.bandwidth > 0).then(|| self.bandwidth as f32 / 4096.0)
    }
}

pub fn width_to_bandwidth(width: f32) -> u16 {
    ((width * 4096.0).round() as i64).clamp(BW_MIN as i64, BW_MAX as i64) as u16
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    /// Firmware build time (y, mo, d, h, mi, s) in an unknown time zone.
    pub build: (u16, u8, u8, u8, u8, u8),
}

/// Finds the MixAmp's control hidraw node: 9886:0038 with the vendor collection.
pub fn find() -> Option<PathBuf> {
    let want = format!("HID_ID=0003:{:08X}:{:08X}", VENDOR, PRODUCT);
    let mut nodes: Vec<_> = fs::read_dir("/sys/class/hidraw").ok()?.flatten().collect();
    nodes.sort_by_key(|e| e.file_name());
    nodes.into_iter().find_map(|e| {
        let dev = e.path().join("device");
        let uevent = fs::read_to_string(dev.join("uevent")).ok()?;
        if !uevent.lines().any(|l| l.eq_ignore_ascii_case(&want)) {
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
                    " (no access: the udev rule that gives the logged-in user the MixAmp's hidraw node is missing; replug the MixAmp after installing it)"
                } else {
                    ""
                };
                Error::Io(format!("can't open {}: {e}{hint}", path.display()))
            })?;
        Ok(MixAmp { file, path: path.to_owned(), verbose: false })
    }

    /// Sends one request and returns the reply data (command echo first).
    pub fn request(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() > FRAME - 3 {
            return Err(Error::Invalid("payload too long".into()));
        }
        let mut buf = [0u8; FRAME];
        while self.file.read(&mut buf).is_ok() {} // drop anything stale

        let mut frame = [0u8; FRAME];
        frame[0] = REPORT_ID;
        frame[1] = command;
        frame[2] = payload.len() as u8;
        frame[3..3 + payload.len()].copy_from_slice(payload);
        if self.verbose {
            eprintln!("> {}", hex(&frame[..3 + payload.len()]));
        }
        self.file.write_all(&frame).map_err(|e| Error::Io(format!("write: {e}")))?;

        // Saving to flash can take a couple of seconds.
        let timeout = if command == cmd::SAVE { 5000 } else { 1500 };
        let deadline = Instant::now() + Duration::from_millis(timeout);
        loop {
            match self.file.read(&mut buf) {
                Ok(n) if n >= 3 && buf[0] == REPORT_ID => {
                    let len = (buf[2] as usize & 0x3f).min(n - 3);
                    if self.verbose {
                        eprintln!("< {}", hex(&buf[..3 + len]));
                    }
                    let data = buf[3..3 + len].to_vec();
                    return match buf[1] {
                        0x00 | 0x02 => Ok(data),
                        0x01 => {
                            let name: String = buf[7.min(n)..n]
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

    /// A read: checks the command echo and returns the data after it.
    fn get(&mut self, command: u8, payload: &[u8], min_len: usize) -> Result<Vec<u8>> {
        let r = self.request(command, payload)?;
        if r.first() != Some(&command) || r.len() < 1 + min_len {
            return Err(Error::Protocol(format!("command 0x{command:02x}: {}", hex(&r))));
        }
        Ok(r[1..].to_vec())
    }

    fn set(&mut self, command: u8, payload: &[u8]) -> Result<()> {
        self.request(command, payload).map(|_| ())
    }

    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let r = self.request(cmd::DEVICE_INFO, &[])?;
        if r.len() < 15 {
            return Err(Error::Protocol(format!("device info: {}", hex(&r))));
        }
        let le16 = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
        Ok(DeviceInfo {
            vendor_id: le16(4),
            product_id: le16(6),
            build: (le16(8), r[10], r[11], r[12], r[13], r[14]),
        })
    }

    /// Active EQ preset, 0..=3.
    pub fn active_preset(&mut self) -> Result<u8> {
        Ok(self.get(cmd::GET_PRESET, &[], 1)?[0])
    }

    pub fn set_active_preset(&mut self, preset: u8) -> Result<()> {
        check_preset(preset)?;
        self.set(cmd::SET_PRESET, &[preset])
    }

    pub fn preset_name(&mut self, preset: u8, saved: bool) -> Result<String> {
        check_preset(preset)?;
        let r = self.get(cmd::GET_NAME, &[preset, saved as u8], 1)?;
        let bytes: Vec<u8> = r[1..].iter().copied().take_while(|&c| c != 0).collect();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn set_preset_name(&mut self, preset: u8, name: &str) -> Result<()> {
        check_preset(preset)?;
        if name.len() > NAME_MAX {
            return Err(Error::Invalid(format!("name is longer than {NAME_MAX} bytes")));
        }
        let mut payload = vec![preset, name.len() as u8 + 1];
        payload.extend(name.as_bytes());
        payload.push(0);
        self.set(cmd::SET_NAME, &payload)
    }

    pub fn gains(&mut self, preset: u8) -> Result<Pair<[i8; EQ_BANDS]>> {
        check_preset(preset)?;
        let r = self.get(cmd::GET_GAINS, &[preset], 11)?;
        let g = |i: usize| (r[i] as i16 - GAIN_OFFSET) as i8;
        Ok(Pair {
            active: std::array::from_fn(|i| g(1 + i)),
            saved: std::array::from_fn(|i| g(6 + i)),
        })
    }

    pub fn set_gains(&mut self, preset: u8, gains: [i8; EQ_BANDS]) -> Result<()> {
        check_preset(preset)?;
        if let Some(g) = gains.iter().find(|g| !(GAIN_MIN..=GAIN_MAX).contains(g)) {
            return Err(Error::Invalid(format!("gain {g} dB is outside {GAIN_MIN}..{GAIN_MAX} dB")));
        }
        let mut payload = vec![preset];
        payload.extend(gains.iter().map(|&g| (g as i16 + GAIN_OFFSET) as u8));
        self.set(cmd::SET_GAINS, &payload)
    }

    /// Band 1..=5 of a preset.
    pub fn band(&mut self, preset: u8, band: u8) -> Result<Pair<Band>> {
        check_preset(preset)?;
        check_band(band)?;
        let r = self.get(cmd::GET_BAND, &[preset, band], 10)?;
        let le16 = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
        Ok(Pair {
            active: Band { bandwidth: le16(2), freq: le16(6) },
            saved: Band { bandwidth: le16(4), freq: le16(8) },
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
        self.set(cmd::SET_BAND, &[preset, band, b0, b1, f0, f1])
    }

    pub fn slider(&mut self, s: Slider) -> Result<Pair<u8>> {
        let r = self.get(cmd::GET_SLIDER, &[s as u8], 3)?;
        if r[0] != s as u8 {
            return Err(Error::Protocol("slider reply for another slider".into()));
        }
        Ok(Pair { active: r[1], saved: r[2] })
    }

    pub fn set_slider(&mut self, s: Slider, percent: u8) -> Result<()> {
        if percent > 100 {
            return Err(Error::Invalid("value must be 0..100".into()));
        }
        self.set(cmd::SET_SLIDER, &[s as u8, percent])
    }

    pub fn noise_gate(&mut self) -> Result<Pair<GateParams>> {
        let r = self.get(cmd::GET_NOISE_GATE, &[], 20)?;
        Ok(Pair {
            active: r[0..10].try_into().unwrap(),
            saved: r[10..20].try_into().unwrap(),
        })
    }

    pub fn set_noise_gate(&mut self, mode: NoiseGate) -> Result<()> {
        self.set(cmd::SET_NOISE_GATE, &mode.params())
    }

    /// ACC reads this when it starts ("EQ default mode"); its meaning isn't known, so it is
    /// only shown, never written.
    pub fn eq_default_mode(&mut self) -> Result<Pair<u8>> {
        let r = self.get(cmd::GET_EQ_DEFAULT_MODE, &[], 2)?;
        Ok(Pair { active: r[0], saved: r[1] })
    }

    /// Stores every active value in flash so it survives a power cycle.
    pub fn save(&mut self) -> Result<()> {
        self.set(cmd::SAVE, &[])
    }
}

fn check_preset(p: u8) -> Result<()> {
    if p < EQ_PRESETS {
        Ok(())
    } else {
        Err(Error::Invalid("preset must be 1..4".into()))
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

/// Returns `$XDG_CONFIG_HOME/astro-mixamp/state.conf` (or `$HOME/.config/...`).
pub fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("astro-mixamp").join("state.conf"))
}

/// Parses a `state.conf` body and returns the 0-based preset index if `preset=` is set.
pub fn parse_preset_state(contents: &str) -> Result<Option<u8>> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(val) = line.strip_prefix("preset=") {
            let v: u8 = val
                .trim()
                .parse()
                .map_err(|_| Error::Invalid(format!("invalid preset in state.conf: {}", val.trim())))?;
            if (1..=EQ_PRESETS).contains(&v) {
                return Ok(Some(v - 1));
            }
            return Err(Error::Invalid(format!("preset in state.conf must be 1..{EQ_PRESETS}, got {v}")));
        }
    }
    Ok(None)
}

/// Loads the locally saved 0-based preset index from `state_path()`, if present.
pub fn load_preset_state() -> Result<Option<u8>> {
    let Some(path) = state_path() else {
        return Ok(None);
    };
    match fs::read_to_string(&path) {
        Ok(contents) => parse_preset_state(&contents),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Io(format!("read {}: {e}", path.display()))),
    }
}

/// Saves the 0-based preset index atomically to `state_path()`.
pub fn save_preset_state(preset: u8) -> Result<()> {
    check_preset(preset)?;
    let path = state_path().ok_or_else(|| Error::Io("cannot determine config directory (HOME not set)".into()))?;
    let dir = path.parent().ok_or_else(|| Error::Io("invalid state path".into()))?;
    fs::create_dir_all(dir).map_err(|e| Error::Io(format!("create {}: {e}", dir.display())))?;
    let tmp = dir.join("state.conf.tmp");
    let body = format!("preset={}\n", preset + 1);
    fs::write(&tmp, body).map_err(|e| Error::Io(format!("write {}: {e}", tmp.display())))?;
    fs::rename(&tmp, &path).map_err(|e| Error::Io(format!("rename {}: {e}", path.display())))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_roundtrip() {
        assert_eq!(width_to_bandwidth(1.0), 4096);
        assert_eq!(width_to_bandwidth(0.01), BW_MIN);
        assert_eq!(width_to_bandwidth(100.0), BW_MAX);
        assert_eq!(Band { freq: 1000, bandwidth: 8192 }.width(), Some(2.0));
        assert_eq!(Band { freq: 95, bandwidth: 0 }.width(), None);
    }

    #[test]
    fn noise_gate_tables() {
        for m in NoiseGate::ALL {
            assert_eq!(NoiseGate::from_params(&m.params()), Some(m));
        }
        assert_eq!(NoiseGate::from_params(&[0; 10]), None);
    }

    #[test]
    fn preset_state_parsing() {
        assert_eq!(parse_preset_state("").unwrap(), None);
        assert_eq!(parse_preset_state("# comment\n\n").unwrap(), None);
        for p in 1..=EQ_PRESETS {
            let s = format!("# saved\n  preset={p}  \n");
            assert_eq!(parse_preset_state(&s).unwrap(), Some(p - 1));
        }
        assert!(parse_preset_state("preset=0").is_err());
        assert!(parse_preset_state("preset=5").is_err());
        assert!(parse_preset_state("preset=abc").is_err());
    }
}
