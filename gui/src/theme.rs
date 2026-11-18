use std::sync::OnceLock;

use eframe::egui;
use egui::{Color32, Stroke};

#[allow(dead_code)] // keycap_* colours come from the keyboard driver this theme was taken from
/// Every color the UI draws with. On Linux it follows the desktop's color scheme
/// (KDE `kdeglobals`, so Breeze / Breeze Dark / any custom scheme and the accent color);
/// otherwise, or with `MIXAMP_THEME=classic`, it is the original teal palette.
pub struct Palette {
    pub dark_mode: bool,
    pub bg_main: Color32,
    pub bg_canvas: Color32,
    pub bg_panel: Color32,
    pub border: Color32,
    pub accent_cyan: Color32,
    pub text_active: Color32,
    pub text_muted: Color32,
    pub keycap_bg: Color32,
    pub keycap_border: Color32,
    pub keycap_text: Color32,
    #[allow(dead_code)]
    pub keycap_selected: Color32,
    pub hovered: Color32,
    pub active: Color32,
}

const CLASSIC: Palette = Palette {
    dark_mode: true,
    bg_main: Color32::from_rgb(26, 38, 44),
    bg_canvas: Color32::from_rgb(20, 30, 35),
    bg_panel: Color32::from_rgb(34, 49, 57),
    border: Color32::from_rgb(44, 65, 76),
    accent_cyan: Color32::from_rgb(0, 229, 201),
    text_active: Color32::from_rgb(240, 246, 250),
    text_muted: Color32::from_rgb(138, 159, 168),
    keycap_bg: Color32::from_rgb(28, 34, 38),
    keycap_border: Color32::from_rgb(52, 64, 72),
    keycap_text: Color32::from_rgb(215, 225, 230),
    keycap_selected: Color32::from_rgb(0, 229, 201),
    hovered: Color32::from_rgb(42, 60, 70),
    active: Color32::from_rgb(48, 70, 82),
};

static PALETTE: OnceLock<Palette> = OnceLock::new();

pub fn pal() -> &'static Palette {
    PALETTE.get_or_init(|| {
        if std::env::var("MIXAMP_THEME").is_ok_and(|v| v == "classic") {
            return CLASSIC;
        }
        system_palette().unwrap_or(CLASSIC)
    })
}

#[allow(dead_code)]
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

#[allow(dead_code)]
fn luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

#[cfg(not(target_os = "linux"))]
fn system_palette() -> Option<Palette> {
    None
}

/// Builds the palette from `~/.config/kdeglobals`.
#[cfg(target_os = "linux")]
fn system_palette() -> Option<Palette> {
    let ini = kde::Ini::load()?;
    let color = |group: &str, key: &str| ini.get(group, key).and_then(kde::parse_rgb);

    let window_bg = color("Colors:Window", "BackgroundNormal")?;
    let window_fg = color("Colors:Window", "ForegroundNormal")?;
    let view_bg = color("Colors:View", "BackgroundNormal").unwrap_or(window_bg);
    let view_fg = color("Colors:View", "ForegroundNormal").unwrap_or(window_fg);
    let button_bg = color("Colors:Button", "BackgroundNormal").unwrap_or(window_bg);
    let muted = color("Colors:Window", "ForegroundInactive")
        .unwrap_or(mix(window_bg, window_fg, 0.6));
    // Plasma's accent color wins over the scheme's selection color when it's set.
    let accent = color("General", "AccentColor")
        .or_else(|| color("Colors:Selection", "BackgroundNormal"))
        .unwrap_or(CLASSIC.accent_cyan);

    Some(Palette {
        dark_mode: luminance(window_bg) < 0.5,
        bg_main: window_bg,
        bg_canvas: view_bg,
        bg_panel: button_bg,
        // Breeze draws frames at roughly 20% foreground over the background.
        border: mix(window_bg, window_fg, 0.2),
        accent_cyan: accent,
        text_active: window_fg,
        text_muted: muted,
        keycap_bg: color("Colors:View", "BackgroundAlternate").unwrap_or(view_bg),
        keycap_border: mix(view_bg, view_fg, 0.25),
        keycap_text: view_fg,
        keycap_selected: accent,
        hovered: mix(button_bg, accent, 0.15),
        active: mix(button_bg, accent, 0.3),
    })
}

/// Use the desktop's UI font (KDE `[General] font=`, else fontconfig's `sans-serif`)
/// as egui's proportional font, so text matches every other app.
pub fn install_system_font(ctx: &egui::Context) {
    #[cfg(target_os = "linux")]
    {
        let mut fonts = egui::FontDefinitions::default();
        let mut front = Vec::new();
        if let Some((name, bytes)) = kde::system_font() {
            front.push((name, bytes));
        }
        // Neither common UI fonts (Noto Sans) nor egui's bundled proportional fonts have
        // the arrow glyphs used on the arrow keycaps, so add whatever sans font
        // fontconfig picks for them (usually DejaVu Sans) right behind the UI font.
        if let Some(bytes) = kde::fc_font("sans-serif:charset=2190 2191 2192 2193") {
            front.push(("symbols-fallback".to_string(), bytes));
        }
        if front.is_empty() {
            return;
        }
        let family = fonts.families.entry(egui::FontFamily::Proportional).or_default();
        for (i, (name, _)) in front.iter().enumerate() {
            family.insert(i, name.clone());
        }
        // egui's bundled fonts stay behind these for icons and emoji.
        for (name, bytes) in front {
            fonts.font_data.insert(name, egui::FontData::from_owned(bytes));
        }
        ctx.set_fonts(fonts);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = ctx;
}

pub fn apply_theme(ctx: &egui::Context, font_size_delta: f32) {
    let p = pal();
    let mut style = (*ctx.style()).clone();
    style.visuals = if p.dark_mode { egui::Visuals::dark() } else { egui::Visuals::light() };
    style.visuals.override_text_color = Some(p.text_active);
    style.visuals.panel_fill = p.bg_main;
    style.visuals.window_fill = p.bg_main;
    style.visuals.extreme_bg_color = p.bg_canvas;
    // A tint, not the full accent: the app draws selected text in the accent color.
    style.visuals.selection.bg_fill = mix(p.bg_panel, p.accent_cyan, 0.3);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, p.text_active);
    style.visuals.hyperlink_color = p.accent_cyan;

    // Widgets styling
    style.visuals.widgets.noninteractive.bg_fill = p.bg_panel;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_muted);

    // egui draws slider tracks (and checkbox boxes) with `bg_fill` and buttons with
    // `weak_bg_fill`. The sections are filled with bg_panel too, so a bg_panel track
    // would be invisible: give it its own shade, and fill it up to the handle.
    style.visuals.widgets.inactive.bg_fill = mix(p.bg_panel, p.text_active, 0.18);
    style.visuals.widgets.inactive.weak_bg_fill = p.bg_panel;
    style.visuals.slider_trailing_fill = true;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_active);

    style.visuals.widgets.hovered.bg_fill = p.hovered;
    style.visuals.widgets.hovered.weak_bg_fill = p.hovered;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent_cyan);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_active);

    style.visuals.widgets.active.bg_fill = p.active;
    style.visuals.widgets.active.weak_bg_fill = p.active;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, p.accent_cyan);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_active);

    // Font styles scaling
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::proportional(11.0 + font_size_delta),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(14.0 + font_size_delta),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(14.0 + font_size_delta),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::proportional(18.0 + font_size_delta),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::monospace(13.0 + font_size_delta),
    );

    ctx.set_style(style);
}

#[cfg(target_os = "linux")]
mod kde {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use eframe::egui::Color32;

    /// Just enough of KDE's INI dialect: `[Group]` headers and `key=value` lines.
    pub struct Ini(HashMap<String, HashMap<String, String>>);

    impl Ini {
        pub fn load() -> Option<Self> {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
            let text = std::fs::read_to_string(config.join("kdeglobals")).ok()?;
            let mut map: HashMap<String, HashMap<String, String>> = HashMap::new();
            let mut group = String::new();
            for line in text.lines() {
                let line = line.trim();
                if let Some(g) = line.strip_prefix('[') {
                    group = g.strip_suffix(']').unwrap_or(g).to_string();
                } else if let Some((k, v)) = line.split_once('=') {
                    map.entry(group.clone())
                        .or_default()
                        .insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            Some(Self(map))
        }

        pub fn get(&self, group: &str, key: &str) -> Option<&str> {
            self.0.get(group)?.get(key).map(String::as_str)
        }
    }

    pub fn parse_rgb(s: &str) -> Option<Color32> {
        let mut it = s.split(',').map(|p| p.trim().parse::<u8>());
        match (it.next(), it.next(), it.next()) {
            (Some(Ok(r)), Some(Ok(g)), Some(Ok(b))) => Some(Color32::from_rgb(r, g, b)),
            _ => None,
        }
    }

    /// (family name, font file bytes) for the desktop UI font.
    pub fn system_font() -> Option<(String, Vec<u8>)> {
        let family = Ini::load()
            .and_then(|ini| ini.get("General", "font").map(|f| f.split(',').next().unwrap_or("").to_string()))
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| "sans-serif".to_string());
        let bytes = fc_font(&format!("{family}:style=Regular"))?;
        Some((family, bytes))
    }

    /// Bytes of the font file fontconfig picks for `pattern`.
    pub fn fc_font(pattern: &str) -> Option<Vec<u8>> {
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", pattern])
            .output()
            .ok()?;
        let path = String::from_utf8(out.stdout).ok()?;
        let path = path.trim();
        // egui's font loader handles TrueType/OpenType outlines, not bitmap or Type1 fonts.
        let lower = path.to_lowercase();
        if !(lower.ends_with(".ttf") || lower.ends_with(".otf")) {
            return None;
        }
        std::fs::read(path).ok()
    }
}
