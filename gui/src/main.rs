//! mixamp-settings: what Astro Command Center does for the MixAmp Pro TR, on Linux.
//!
//! Reads every setting from the MixAmp, writes changes as you make them (they take
//! effect at once), and "Save to MixAmp" stores them in its flash.

mod theme;

use astro_mixamp::*;
use eframe::egui::{self, Color32, RichText, Stroke};
use std::time::{Duration, Instant};
use theme::pal;

fn main() -> std::result::Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 860.0])
            .with_min_inner_size([480.0, 520.0])
            .with_title("MixAmp")
            // Wayland app id = .desktop file name (icon + task manager grouping).
            .with_app_id("mixamp-settings"),
        ..Default::default()
    };
    eframe::run_native(
        "mixamp-settings",
        options,
        Box::new(|cc| {
            theme::install_system_font(&cc.egui_ctx);
            theme::apply_theme(&cc.egui_ctx, 0.0);
            Ok(Box::new(App::new()))
        }),
    )
}

/// Everything read from the device. `None` = the MixAmp didn't answer that request.
#[derive(Clone, Default)]
struct Model {
    name: String,
    firmware: Option<String>,
    balance: Option<u8>,
    default_balance: Option<Pair<u8>>,
    sliders: Vec<(Slider, Option<Pair<u8>>)>,
    noise_gate: Option<Pair<u8>>,
    mic_eq: Option<Pair<u8>>,
    active_preset: Option<u8>,
    presets: Vec<PresetModel>,
}

#[derive(Clone, Default)]
struct PresetModel {
    number: u8,
    name: Option<Pair<String>>,
    gains: Option<Pair<[i8; EQ_BANDS]>>,
    bands: Vec<Option<Pair<Band>>>,
}

impl PresetModel {
    fn dirty(&self) -> bool {
        self.name.as_ref().is_some_and(|p| p.active != p.saved)
            || self.gains.is_some_and(|p| p.active != p.saved)
            || self.bands.iter().flatten().any(|p| p.active != p.saved)
    }
}

impl Model {
    fn read(m: &mut MixAmp) -> Model {
        let pair = |a: Result<u8>, s: Result<u8>| Some(Pair { active: a.ok()?, saved: s.ok()? });
        let presets = EQ_PRESETS
            .map(|p| PresetModel {
                number: p,
                name: m.preset_name(p, false).ok().map(|a| {
                    let saved = m.preset_name(p, true).unwrap_or_else(|_| a.clone());
                    Pair { active: a, saved }
                }),
                gains: m.gains(p).ok(),
                bands: (1..=EQ_BANDS as u8).map(|b| m.band(p, b).ok()).collect(),
            })
            .collect();
        Model {
            name: product_name(&m.path).unwrap_or_else(|| "Astro MixAmp".into()),
            firmware: m.device_info().ok().map(|i| i.firmware),
            balance: m.balance().ok(),
            default_balance: pair(m.default_balance(false), m.default_balance(true)),
            sliders: Slider::ALL.into_iter().map(|s| (s, m.slider(s).ok())).collect(),
            noise_gate: m.noise_gate().ok(),
            mic_eq: pair(m.mic_eq(false), m.mic_eq(true)),
            active_preset: m.active_preset().ok(),
            presets,
        }
    }

    fn dirty(&self) -> bool {
        self.default_balance.is_some_and(|p| p.active != p.saved)
            || self.sliders.iter().any(|(_, p)| p.is_some_and(|p| p.active != p.saved))
            || self.noise_gate.is_some_and(|p| p.active != p.saved)
            || self.mic_eq.is_some_and(|p| p.active != p.saved)
            || self.presets.iter().any(PresetModel::dirty)
    }
}

/// A change waiting to be sent. Same `key` = later one replaces earlier one.
#[derive(Clone, PartialEq)]
enum Change {
    Slider(Slider, u8),
    Gains(u8, [i8; EQ_BANDS]),
    Band(u8, u8, Band),
    NoiseGate(NoiseGate),
    MicEq(u8),
    DefaultBalance(u8),
    Name(u8, String),
}

impl Change {
    fn key(&self) -> String {
        match self {
            Change::Slider(s, _) => format!("s{}", *s as u8),
            Change::Gains(p, _) => format!("g{p}"),
            Change::Band(p, b, _) => format!("b{p}{b}"),
            Change::NoiseGate(_) => "n".into(),
            Change::MicEq(_) => "m".into(),
            Change::DefaultBalance(_) => "d".into(),
            Change::Name(p, _) => format!("t{p}"),
        }
    }

    fn send(&self, m: &mut MixAmp) -> Result<()> {
        match self {
            Change::Slider(s, v) => m.set_slider(*s, *v),
            Change::Gains(p, g) => m.set_gains(*p, *g),
            Change::Band(p, b, band) => m.set_band(*p, *b, *band),
            Change::NoiseGate(g) => m.set_noise_gate(*g),
            Change::MicEq(v) => m.set_mic_eq(*v),
            Change::DefaultBalance(v) => m.set_default_balance(*v),
            Change::Name(p, n) => m.set_preset_name(*p, n),
        }
    }
}

struct App {
    dev: Option<MixAmp>,
    model: Model,
    error: Option<String>,
    notice: Option<(String, Instant)>,
    last_connect: Option<Instant>,
    last_poll: Instant,
    pending: Vec<Change>,
    last_flush: Instant,
    name_edit: String,
    show_bands: bool,
}

impl App {
    fn new() -> Self {
        let mut app = App {
            dev: None,
            model: Model::default(),
            error: None,
            notice: None,
            last_connect: None,
            last_poll: Instant::now(),
            pending: Vec::new(),
            last_flush: Instant::now(),
            name_edit: String::new(),
            show_bands: false,
        };
        app.connect();
        app
    }

    fn connect(&mut self) {
        self.last_connect = Some(Instant::now());
        match MixAmp::open_default() {
            Ok(mut m) => {
                self.model = Model::read(&mut m);
                self.dev = Some(m);
                self.error = None;
                self.sync_name_edit();
            }
            Err(e) => {
                self.dev = None;
                self.error = Some(e.to_string());
            }
        }
    }

    fn sync_name_edit(&mut self) {
        self.name_edit = self.active().and_then(|p| p.name.as_ref()).map(|n| n.active.clone()).unwrap_or_default();
    }

    fn active(&self) -> Option<&PresetModel> {
        let a = self.model.active_preset?;
        self.model.presets.iter().find(|p| p.number == a)
    }

    fn queue(&mut self, c: Change) {
        let k = c.key();
        self.pending.retain(|p| p.key() != k);
        self.pending.push(c);
    }

    /// Sends queued changes at most every 60 ms, so dragging a slider doesn't flood the MixAmp.
    fn flush(&mut self, force: bool) {
        if self.pending.is_empty() || (!force && self.last_flush.elapsed() < Duration::from_millis(60)) {
            return;
        }
        self.last_flush = Instant::now();
        let Some(dev) = self.dev.as_mut() else {
            self.pending.clear();
            return;
        };
        for c in std::mem::take(&mut self.pending) {
            if let Err(e) = c.send(dev) {
                if matches!(e, Error::Io(_)) {
                    self.dev = None;
                }
                self.error = Some(e.to_string());
                return;
            }
        }
        self.error = None;
    }

    fn device_op(&mut self, f: impl FnOnce(&mut MixAmp) -> Result<()>, ok: &str) {
        self.flush(true);
        let Some(dev) = self.dev.as_mut() else { return };
        match f(dev) {
            Ok(()) => {
                self.model = Model::read(dev);
                self.notice = Some((ok.into(), Instant::now()));
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let p = pal();
    egui::Frame::none()
        .fill(p.bg_panel)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(8.0)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().color(p.accent_cyan));
            ui.add_space(6.0);
            body(ui);
        });
    ui.add_space(10.0);
}

fn unsupported(ui: &mut egui::Ui) {
    ui.label(RichText::new("not reported by this MixAmp").color(pal().text_muted));
}

/// A 0-100 slider row bound to a `Pair`; returns the new value when the user moved it.
fn percent_row(ui: &mut egui::Ui, label: &str, value: &mut Option<Pair<u8>>, hint: &str) -> Option<u8> {
    ui.label(label).on_hover_text(hint);
    let mut changed = None;
    match value {
        Some(p) => {
            let r = ui.add(egui::Slider::new(&mut p.active, 0..=100).suffix(" %"));
            if r.changed() {
                changed = Some(p.active);
            }
            if p.active != p.saved {
                ui.label(RichText::new(format!("saved {}", p.saved)).color(pal().text_muted).small());
            } else {
                ui.label("");
            }
        }
        None => {
            unsupported(ui);
            ui.label("");
        }
    }
    ui.end_row();
    changed
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Reconnect every 2 s while unplugged; poll the balance knob while connected.
        if self.dev.is_none() && self.last_connect.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.connect();
        }
        if self.last_poll.elapsed() > Duration::from_millis(400) {
            self.last_poll = Instant::now();
            if let Some(dev) = self.dev.as_mut() {
                match dev.balance() {
                    Ok(b) => self.model.balance = Some(b),
                    Err(Error::Io(e)) => {
                        self.dev = None;
                        self.error = Some(e);
                    }
                    Err(_) => {}
                }
            }
        }
        self.flush(false);
        ctx.request_repaint_after(Duration::from_millis(if self.pending.is_empty() { 400 } else { 60 }));

        let p = pal();
        egui::TopBottomPanel::bottom("footer").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let dirty = self.model.dirty();
                let save = ui
                    .add_enabled(self.dev.is_some() && dirty, egui::Button::new("Save to MixAmp"))
                    .on_hover_text("Store the current settings in the MixAmp's flash, so they survive unplugging it");
                if save.clicked() {
                    self.device_op(|m| m.save(), "Saved to the MixAmp");
                }
                if ui
                    .add_enabled(self.dev.is_some(), egui::Button::new("Reload"))
                    .on_hover_text("Read every setting from the MixAmp again")
                    .clicked()
                {
                    self.device_op(|_| Ok(()), "Reloaded");
                    self.sync_name_edit();
                }
                if dirty {
                    ui.label(RichText::new("Unsaved changes: lost when the MixAmp powers off").color(p.text_muted));
                } else if let Some((n, t)) = &self.notice {
                    if t.elapsed() < Duration::from_secs(4) {
                        ui.label(RichText::new(n).color(p.accent_cyan));
                    }
                }
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // ── status line
                ui.horizontal(|ui| {
                    let (color, text) = match (&self.dev, &self.error) {
                        (Some(_), None) => (Color32::from_rgb(80, 200, 120), self.model.name.clone()),
                        (Some(_), Some(e)) => (Color32::from_rgb(230, 170, 60), e.clone()),
                        (None, e) => (Color32::from_rgb(220, 80, 80), e.clone().unwrap_or_default()),
                    };
                    ui.label(RichText::new("●").color(color));
                    ui.label(text);
                    if let Some(fw) = &self.model.firmware {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("firmware {fw}")).color(p.text_muted));
                        });
                    }
                });
                ui.add_space(8.0);
                if self.dev.is_none() {
                    ui.label(
                        "Plug in the MixAmp (PC mode). If it is plugged in, the udev rule that lets \
                         you open its control interface is missing; see the README.",
                    );
                    return;
                }

                // ── balance
                section(ui, "Game / voice balance", |ui| {
                    match self.model.balance {
                        Some(b) => {
                            let game = 1.0 - b as f32 / 255.0;
                            ui.horizontal(|ui| {
                                ui.label("Voice");
                                ui.add(
                                    egui::ProgressBar::new(game)
                                        .desired_width(ui.available_width() - 50.0)
                                        .text(format!("{:.0} % game", game * 100.0)),
                                );
                                ui.label("Game");
                            });
                            ui.label(RichText::new("Set with the knob on the MixAmp.").color(p.text_muted).small());
                        }
                        None => unsupported(ui),
                    }
                    if let Some(d) = &mut self.model.default_balance {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("At power-on").on_hover_text("Balance the MixAmp starts with (0 = all game, 255 = all voice)");
                            let mut v = 255 - d.active; // slider runs voice → game like the bar
                            if ui.add(egui::Slider::new(&mut v, 0..=255).show_value(false)).changed() {
                                d.active = 255 - v;
                                let a = d.active;
                                self.pending.retain(|c| !matches!(c, Change::DefaultBalance(_)));
                                self.pending.push(Change::DefaultBalance(a));
                            }
                        });
                    }
                });

                // ── EQ
                let mut new_preset = None;
                let mut change = None;
                section(ui, "Equalizer", |ui| {
                    ui.horizontal(|ui| {
                        for pm in &self.model.presets {
                            let label = pm
                                .name
                                .as_ref()
                                .map(|n| n.active.clone())
                                .filter(|n| !n.is_empty())
                                .unwrap_or_else(|| format!("Preset {}", pm.number));
                            let selected = self.model.active_preset == Some(pm.number);
                            if ui.selectable_label(selected, format!("{}  {label}", pm.number)).clicked() && !selected {
                                new_preset = Some(pm.number);
                            }
                        }
                    });
                    ui.label(
                        RichText::new("The MixAmp's EQ button cycles these too.").color(p.text_muted).small(),
                    );
                    ui.add_space(6.0);
                    let Some(active) = self.model.active_preset else {
                        unsupported(ui);
                        return;
                    };
                    let Some(pm) = self.model.presets.iter_mut().find(|x| x.number == active) else { return };
                    match &mut pm.gains {
                        Some(g) => {
                            ui.horizontal(|ui| {
                                for i in 0..EQ_BANDS {
                                    ui.vertical(|ui| {
                                        ui.set_width(70.0);
                                        let mut v = g.active[i] as i32;
                                        let r = ui.add(
                                            egui::Slider::new(&mut v, GAIN_MIN as i32..=GAIN_MAX as i32)
                                                .vertical()
                                                .suffix(" dB"),
                                        );
                                        if r.changed() {
                                            g.active[i] = v as i8;
                                            change = Some(Change::Gains(active, g.active));
                                        }
                                        let f = pm.bands.get(i).copied().flatten().map(|b| b.active.freq);
                                        ui.label(match f {
                                            Some(f) if f >= 1000 => format!("{:.1} kHz", f as f32 / 1000.0),
                                            Some(f) => format!("{f} Hz"),
                                            None => format!("band {}", i + 1),
                                        });
                                    });
                                }
                            });
                            if ui.button("Flat").clicked() {
                                g.active = [0; EQ_BANDS];
                                change = Some(Change::Gains(active, g.active));
                            }
                        }
                        None => unsupported(ui),
                    }
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.show_bands, "Band frequencies and widths");
                    if self.show_bands {
                        egui::Grid::new("bands").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
                            for (i, slot) in pm.bands.iter_mut().enumerate() {
                                let b = i as u8 + 1;
                                ui.label(format!("Band {b}"));
                                match slot {
                                    Some(band) => {
                                        let mut f = band.active.freq;
                                        if ui
                                            .add(egui::DragValue::new(&mut f).range(FREQ_MIN..=FREQ_MAX).suffix(" Hz").speed(5.0))
                                            .changed()
                                        {
                                            band.active.freq = f;
                                            change = Some(Change::Band(active, b, band.active));
                                        }
                                        match band.active.q() {
                                            Some(q) => {
                                                let mut q = q;
                                                if ui
                                                    .add(egui::DragValue::new(&mut q).range(0.34..=10.0).speed(0.02).prefix("Q "))
                                                    .changed()
                                                {
                                                    band.active.bandwidth = q_to_bandwidth(q);
                                                    change = Some(Change::Band(active, b, band.active));
                                                }
                                            }
                                            None => {
                                                ui.label(if b == 1 { "low shelf" } else { "high shelf" });
                                            }
                                        }
                                    }
                                    None => {
                                        unsupported(ui);
                                        ui.label("");
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    }
                    if pm.name.is_some() {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            let r = ui.add(egui::TextEdit::singleline(&mut self.name_edit).char_limit(30).desired_width(200.0));
                            let current = pm.name.as_ref().map(|n| n.active.clone()).unwrap_or_default();
                            if (ui.add_enabled(self.name_edit != current, egui::Button::new("Rename")).clicked()
                                || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                                && self.name_edit != current
                            {
                                if let Some(n) = &mut pm.name {
                                    n.active = self.name_edit.clone();
                                }
                                change = Some(Change::Name(active, self.name_edit.clone()));
                            }
                        });
                    }
                });
                if let Some(c) = change {
                    self.queue(c);
                }
                if let Some(np) = new_preset {
                    self.device_op(|m| m.set_active_preset(np), "Preset switched");
                    self.sync_name_edit();
                }

                // ── mic
                let mut changes = Vec::new();
                section(ui, "Microphone", |ui| {
                    egui::Grid::new("mic").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
                        for (s, v) in self.model.sliders.iter_mut() {
                            let hint = match s {
                                Slider::Mic => "Mic gain",
                                Slider::Sidetone => "How much of your own voice you hear in the headset",
                                _ => continue,
                            };
                            if let Some(x) = percent_row(ui, s.label(), v, hint) {
                                changes.push(Change::Slider(*s, x));
                            }
                        }
                        ui.label("Noise gate").on_hover_text("Cuts background noise when you're not talking");
                        match &mut self.model.noise_gate {
                            Some(g) => {
                                let cur = NoiseGate::from_u8(g.active);
                                egui::ComboBox::from_id_source("gate")
                                    .selected_text(cur.map_or(format!("mode {}", g.active), |c| c.label().to_string()))
                                    .show_ui(ui, |ui| {
                                        for m in NoiseGate::ALL {
                                            if ui.selectable_label(cur == Some(m), m.label()).clicked() {
                                                g.active = m as u8;
                                                changes.push(Change::NoiseGate(m));
                                            }
                                        }
                                    });
                            }
                            None => unsupported(ui),
                        }
                        ui.label("");
                        ui.end_row();
                        ui.label("Mic EQ").on_hover_text("Microphone EQ preset; ACC doesn't name them");
                        match &mut self.model.mic_eq {
                            Some(e) => {
                                ui.horizontal(|ui| {
                                    for v in 0..=2u8 {
                                        if ui.selectable_label(e.active == v, format!("{}", v + 1)).clicked() {
                                            e.active = v;
                                            changes.push(Change::MicEq(v));
                                        }
                                    }
                                });
                            }
                            None => unsupported(ui),
                        }
                        ui.label("");
                        ui.end_row();
                    });
                });

                // ── stream mix
                section(ui, "Stream mix", |ui| {
                    ui.label(
                        RichText::new(
                            "What goes out of the stream port, and into PipeWire's \"MixAmp Stream Mix\" input.",
                        )
                        .color(p.text_muted)
                        .small(),
                    );
                    egui::Grid::new("stream").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
                        for (s, v) in self.model.sliders.iter_mut() {
                            if matches!(s, Slider::Mic | Slider::Sidetone) {
                                continue;
                            }
                            let label = s.label().trim_start_matches("Stream mix: ");
                            if let Some(x) = percent_row(ui, label, v, "") {
                                changes.push(Change::Slider(*s, x));
                            }
                        }
                    });
                });
                for c in changes {
                    self.queue(c);
                }

                ui.label(
                    RichText::new(
                        "Firmware updates and Dolby settings need Astro Command Center on Windows.",
                    )
                    .color(p.text_muted)
                    .small(),
                );
            });
        });
    }
}
