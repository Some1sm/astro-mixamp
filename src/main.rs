//! `mixamp`: command-line control for the Astro MixAmp Pro TR.

use astro_mixamp::*;
use std::process::ExitCode;

const HELP: &str = "\
mixamp - control an Astro MixAmp Pro TR (what Astro Command Center does on Windows)

USAGE: mixamp [-v] [--device /dev/hidrawN] <command> [args]

  status                 everything the MixAmp reports (default)
  preset [1-3]           show or switch the active EQ preset
  eq [-p N] G1..G5       set the five band gains in dB (-7..7) of preset N (default: active)
  band [-p N] B HZ [Q]   set band B (1-5) centre frequency (80..15000) and, for 2-4, the Q
  name [-p N] TEXT       rename a preset
  mic 0-100              mic level
  sidetone 0-100         how much of your own voice you hear
  stream mic|voice|game|aux 0-100
                         levels in the stream-port (USB stream / line out) mix
  noise-gate streaming|night|home|tournament
  mic-eq 0-2             microphone EQ preset
  default-balance 0-255  game/voice balance applied at power-on (0 = all game)
  save                   store the current values in the MixAmp's flash
  raw CMD [BYTE...]      send a raw request (hex) and print the reply

Changes take effect at once but are lost when the MixAmp loses power unless you run
`mixamp save`. Firmware updates are not possible on Linux; use ACC on Windows.
";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = take_flag(&mut args, &["-v", "--verbose"]);
    let device = take_opt(&mut args, "--device");
    if take_flag(&mut args, &["-h", "--help"]) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match run(args, device, verbose) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mixamp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn take_flag(args: &mut Vec<String>, names: &[&str]) -> bool {
    let before = args.len();
    args.retain(|a| !names.contains(&a.as_str()));
    args.len() != before
}

fn take_opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn num<T: std::str::FromStr>(s: Option<&String>, what: &str) -> Result<T> {
    s.ok_or_else(|| Error::Invalid(format!("missing {what}")))?
        .parse()
        .map_err(|_| Error::Invalid(format!("bad {what}: {}", s.unwrap())))
}

fn run(mut args: Vec<String>, device: Option<String>, verbose: bool) -> Result<()> {
    let mut m = match &device {
        Some(p) => MixAmp::open(p.as_ref())?,
        None => MixAmp::open_default()?,
    };
    m.verbose = verbose;
    let preset_opt = take_opt(&mut args, "-p").map(|p| num::<u8>(Some(&p), "preset")).transpose()?;
    let preset = |m: &mut MixAmp| match preset_opt {
        Some(p) => Ok(p),
        None => m.active_preset(),
    };
    let cmd = if args.is_empty() { "status".to_string() } else { args.remove(0) };
    match cmd.as_str() {
        "status" => status(&mut m),
        "preset" => match args.first() {
            None => {
                let p = m.active_preset()?;
                println!("{p} ({})", m.preset_name(p, false).unwrap_or_default());
                Ok(())
            }
            Some(_) => m.set_active_preset(num(args.first(), "preset")?),
        },
        "eq" => {
            if args.len() != EQ_BANDS {
                return Err(Error::Invalid("eq needs five gains, e.g. `mixamp eq 2 0 -1 0 3`".into()));
            }
            let mut g = [0i8; EQ_BANDS];
            for (i, a) in args.iter().enumerate() {
                g[i] = num(Some(a), "gain")?;
            }
            let p = preset(&mut m)?;
            m.set_gains(p, g)
        }
        "band" => {
            let b: u8 = num(args.first(), "band")?;
            let freq: u16 = num(args.get(1), "frequency")?;
            let p = preset(&mut m)?;
            let bandwidth = match args.get(2) {
                Some(q) => q_to_bandwidth(num(Some(q), "Q")?),
                None => m.band(p, b)?.active.bandwidth,
            };
            m.set_band(p, b, Band { freq, bandwidth })
        }
        "name" => {
            let p = preset(&mut m)?;
            m.set_preset_name(p, &args.join(" "))
        }
        "mic" => m.set_slider(Slider::Mic, num(args.first(), "level")?),
        "sidetone" => m.set_slider(Slider::Sidetone, num(args.first(), "level")?),
        "stream" => {
            let s = match args.first().map(String::as_str) {
                Some("mic") => Slider::StreamMic,
                Some("voice" | "chat") => Slider::StreamChat,
                Some("game") => Slider::StreamGame,
                Some("aux") => Slider::StreamAux,
                _ => return Err(Error::Invalid("stream mic|voice|game|aux 0-100".into())),
            };
            m.set_slider(s, num(args.get(1), "level")?)
        }
        "noise-gate" => {
            let name = args.first().map(String::as_str).unwrap_or("");
            let mode = NoiseGate::ALL
                .into_iter()
                .find(|g| g.name() == name)
                .ok_or_else(|| Error::Invalid("noise-gate streaming|night|home|tournament".into()))?;
            m.set_noise_gate(mode)
        }
        "mic-eq" => m.set_mic_eq(num(args.first(), "mic EQ")?),
        "default-balance" => m.set_default_balance(num(args.first(), "balance")?),
        "save" => {
            m.save()?;
            println!("saved to the MixAmp's flash");
            Ok(())
        }
        "raw" => {
            let bytes = args
                .iter()
                .map(|a| u8::from_str_radix(a.trim_start_matches("0x"), 16))
                .collect::<std::result::Result<Vec<u8>, _>>()
                .map_err(|_| Error::Invalid("raw takes hex bytes".into()))?;
            let (&c, payload) = bytes.split_first().ok_or_else(|| Error::Invalid("raw CMD [BYTE...]".into()))?;
            println!("{}", hex(&m.request(c, payload)?));
            Ok(())
        }
        other => Err(Error::Invalid(format!("unknown command `{other}` (see mixamp --help)"))),
    }
}

/// Prints one line per setting; a failed read shows the error instead of stopping.
fn status(m: &mut MixAmp) -> Result<()> {
    let name = product_name(&m.path).unwrap_or_default();
    println!("Device      {name} ({})", m.path.display());
    match m.device_info() {
        Ok(i) => {
            let (y, mo, d, h, mi, _) = i.build;
            println!(
                "Firmware    {} (built {y}-{mo:02}-{d:02} {h:02}:{mi:02}), id {:04x}:{:04x}",
                i.firmware, i.vendor_id, i.product_id
            );
        }
        Err(e) => println!("Firmware    ? ({e})"),
    }
    fn pair<T: std::fmt::Display + PartialEq>(p: Pair<T>) -> String {
        if p.active == p.saved {
            p.active.to_string()
        } else {
            format!("{} (saved: {})", p.active, p.saved)
        }
    }
    match m.balance() {
        Ok(b) => println!("Balance     {b}/255 ({}% game, knob position)", 100 - (b as u32 * 100 / 255)),
        Err(e) => println!("Balance     ? ({e})"),
    }
    match (m.default_balance(false), m.default_balance(true)) {
        (Ok(a), Ok(s)) => println!("Default bal {}", pair(Pair { active: a, saved: s })),
        (Err(e), _) | (_, Err(e)) => println!("Default bal ? ({e})"),
    }
    for s in Slider::ALL {
        match m.slider(s) {
            Ok(p) => println!("{:<20}{}", s.label(), pair(p)),
            Err(e) => println!("{:<20}? ({e})", s.label()),
        }
    }
    match m.noise_gate() {
        Ok(p) => {
            let n = |v: u8| NoiseGate::from_u8(v).map_or(format!("unknown {v}"), |g| g.name().to_string());
            println!("{:<20}{}", "Noise gate", pair(Pair { active: n(p.active), saved: n(p.saved) }));
        }
        Err(e) => println!("{:<20}? ({e})", "Noise gate"),
    }
    match (m.mic_eq(false), m.mic_eq(true)) {
        (Ok(a), Ok(s)) => println!("{:<20}{}", "Mic EQ", pair(Pair { active: a, saved: s })),
        (Err(e), _) | (_, Err(e)) => println!("{:<20}? ({e})", "Mic EQ"),
    }
    let active = m.active_preset();
    match &active {
        Ok(p) => println!("{:<20}{p}", "Active EQ preset"),
        Err(e) => println!("{:<20}? ({e})", "Active EQ preset"),
    }
    for p in EQ_PRESETS {
        let mark = if active.as_ref().ok() == Some(&p) { "*" } else { " " };
        let name = m.preset_name(p, false).unwrap_or_else(|e| format!("? ({e})"));
        println!("{mark}Preset {p}: {name}");
        let gains = m.gains(p);
        for b in 1..=EQ_BANDS as u8 {
            let g = match &gains {
                Ok(g) => format!("{:+} dB", g.active[b as usize - 1]),
                Err(_) => "?".into(),
            };
            match m.band(p, b) {
                Ok(band) => {
                    let q = band.active.q().map_or("shelf".into(), |q| format!("Q {q:.2}"));
                    println!("    band {b}: {:>5} Hz  {g:>6}  {q}", band.active.freq);
                }
                Err(e) => println!("    band {b}: ? ({e})  {g}"),
            }
        }
        if let Err(e) = &gains {
            println!("    gains: ? ({e})");
        }
    }
    Ok(())
}
