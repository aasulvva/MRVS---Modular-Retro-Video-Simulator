//! The preview's scopes, drawn (#25): the waveform monitor and the vectorscope in a column beside
//! the picture, and the full raster in its place. The maths is `mrvs_frontend::scope`'s; this
//! turns its histograms into textures (remade only when the frame or a setting changes) and
//! paints the graticules, targets and readouts over them.
//!
//! What they read: an `[ANALOG-VIDEO]` target's raw fields (the volts, sync and burst included), or a
//! `[DIGITAL-VIDEO]` frame. A selected line (clicked on the picture or the raster) narrows both scopes
//! to it: a picture row for a frame, a frame line for an analog signal.
//!
//! Below them, the audio meters ([`crate::audio_meters`]) of the frame's audio.

use std::sync::Arc;

use egui::{
    Align2, Color32, ColorImage, FontId, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui,
    pos2, vec2,
};
use mrvs_core::signal::{AnalogField, AnalogFormat, Signal, SignalForm};
use mrvs_frontend::audio_level::Reading;
use mrvs_frontend::preview::{AudioView, Entry};
use mrvs_frontend::scope::{
    Arrangement, Bars, Probe, RASTER_MAX_WIDTH, RasterImage, RasterSettings, Source, Trace,
    VectorSettings, Vectors, Waveform, WaveformMode, WaveformSettings, raster, vectorscope,
    waveform,
};

/// What the scopes look at: the shown frame and, for an `[ANALOG-VIDEO]` target, its fields (one in
/// field mode).
pub struct Input {
    pub entry: Option<Arc<Entry>>,
    pub fields: Vec<Arc<Signal>>,
    /// The target's analog format, if it is `[ANALOG-VIDEO]`.
    pub analog: Option<AnalogFormat>,
    /// Which frame and field these are, so a texture is remade only when they change.
    pub position: (u64, Option<usize>),
    /// The frame's metered audio, and each port's reading.
    pub audio: Vec<AudioView>,
    pub readings: Vec<Reading>,
    /// The target is an audio port: there is no picture for the video scopes.
    pub audio_target: bool,
}

impl Input {
    fn analog_fields(&self) -> Vec<&AnalogField> {
        self.fields
            .iter()
            .filter_map(|s| match &**s {
                Signal::AnalogVideo(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    /// Something that changes when the data does.
    fn identity(&self) -> (usize, usize, u64, Option<usize>) {
        (
            self.entry.as_ref().map_or(0, |e| Arc::as_ptr(e) as usize),
            self.fields.first().map_or(0, |f| Arc::as_ptr(f) as usize),
            self.position.0,
            self.position.1,
        )
    }

    /// Whether there is anything to look at yet.
    fn ready(&self) -> bool {
        match self.analog {
            Some(_) => !self.fields.is_empty(),
            None => self.entry.is_some(),
        }
    }
}

/// A computed scope and its texture, kept until what it was made from changes.
struct Memo<T> {
    key: Option<String>,
    value: Option<Result<T, String>>,
    texture: Option<TextureHandle>,
}

impl<T> Default for Memo<T> {
    fn default() -> Self {
        Memo {
            key: None,
            value: None,
            texture: None,
        }
    }
}

impl<T> Memo<T> {
    /// The value for `key`, computed (and its image made) if `key` is new and the input is
    /// ready; otherwise the last one stays.
    fn get(
        &mut self,
        ctx: &egui::Context,
        name: &str,
        key: String,
        ready: bool,
        compute: impl FnOnce() -> Result<T, String>,
        image: impl FnOnce(&T) -> ColorImage,
    ) -> (Option<&Result<T, String>>, Option<&TextureHandle>) {
        if ready && self.key.as_ref() != Some(&key) {
            let value = compute();
            if let Ok(v) = &value {
                let img = image(v);
                match &mut self.texture {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => {
                        self.texture = Some(ctx.load_texture(name, img, TextureOptions::LINEAR))
                    }
                }
            }
            self.value = Some(value);
            self.key = Some(key);
        }
        (self.value.as_ref(), self.texture.as_ref())
    }
}

/// The scopes' settings and what they last drew.
pub struct Scopes {
    pub waveform: bool,
    pub vectors: bool,
    /// The audio meters, when there is audio.
    pub audio: bool,
    pub wave: WaveformSettings,
    pub vector: VectorSettings,
    pub raster: RasterSettings,
    /// The selected line: a picture row (`[DIGITAL-VIDEO]`) or a frame line (`[ANALOG-VIDEO]`).
    pub line: Option<u32>,
    wave_memo: Memo<Waveform>,
    vector_memo: Memo<(Vectors, Option<&'static str>)>,
    raster_memo: Memo<RasterImage>,
}

impl Default for Scopes {
    fn default() -> Self {
        Scopes {
            waveform: false,
            vectors: false,
            audio: true,
            wave: WaveformSettings::default(),
            vector: VectorSettings {
                gain: 1.0,
                ..VectorSettings::default()
            },
            raster: RasterSettings {
                dropouts: true,
                ..RasterSettings::default()
            },
            line: None,
            wave_memo: Memo::default(),
            vector_memo: Memo::default(),
            raster_memo: Memo::default(),
        }
    }
}

/// Phosphor colours: white-green for one trace, the channel's colour in an R'G'B' parade.
const PHOSPHOR: [u8; 3] = [170, 255, 180];
const PARADE: [[u8; 3]; 3] = [[255, 110, 110], [120, 255, 120], [130, 160, 255]];

fn trace_image(trace: &Trace, tint: impl Fn(usize) -> [u8; 3]) -> ColorImage {
    let intensity = trace.intensity();
    let mut rgba = vec![0u8; trace.width * trace.height * 4];
    for (i, (px, v)) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(intensity)
        .enumerate()
    {
        let [r, g, b] = tint(i % trace.width);
        let k = v.clamp(0.0, 1.0);
        *px = [
            (f32::from(r) * k) as u8,
            (f32::from(g) * k) as u8,
            (f32::from(b) * k) as u8,
            255,
        ];
    }
    ColorImage::from_rgba_unmultiplied([trace.width, trace.height], &rgba)
}

fn whole() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
}

fn grid_colour(major: bool) -> Color32 {
    if major {
        Color32::from_rgba_unmultiplied(230, 200, 90, 150)
    } else {
        Color32::from_rgba_unmultiplied(230, 200, 90, 60)
    }
}

impl Scopes {
    /// What the waveform, vectorscope and raster last drew: nothing yet, or what went wrong (for
    /// tests).
    #[doc(hidden)]
    pub fn drawn(&self) -> [Option<Result<(), String>>; 3] {
        fn of<T>(m: &Memo<T>) -> Option<Result<(), String>> {
            m.value
                .as_ref()
                .map(|v| v.as_ref().map(|_| ()).map_err(Clone::clone))
        }
        [
            of(&self.wave_memo),
            of(&self.vector_memo),
            of(&self.raster_memo),
        ]
    }

    /// Whether the column has anything to show.
    pub fn any(&self, input: &Input) -> bool {
        self.video(input) || self.meters(input)
    }

    fn video(&self, input: &Input) -> bool {
        (self.waveform || self.vectors) && !input.audio_target
    }

    fn meters(&self, input: &Input) -> bool {
        self.audio && !input.audio.is_empty()
    }

    /// The column beside the picture: the scopes that are on, stacked, the audio meters last.
    pub fn column(&mut self, ui: &mut Ui, input: &Input) {
        let video = self.video(input);
        if self.meters(input) {
            if video {
                let h = ui.available_height() * 0.6;
                ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
                    self.video_column(ui, input)
                });
                ui.separator();
            }
            crate::audio_meters::strip(ui, &input.audio, &input.readings, false);
        } else {
            self.video_column(ui, input);
        }
    }

    fn video_column(&mut self, ui: &mut Ui, input: &Input) {
        let both = self.waveform && self.vectors;
        let height = ui.available_height();
        if self.waveform {
            let h = if both { height * 0.5 } else { height };
            ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
                self.waveform_ui(ui, input)
            });
        }
        if self.vectors {
            self.vectors_ui(ui, input);
        }
    }

    fn line_chip(&mut self, ui: &mut Ui, analog: bool) {
        match self.line {
            Some(l) => {
                let what = if analog { "line" } else { "row" };
                if ui
                    .small_button(format!("{what} {l} ×"))
                    .on_hover_text("Show every line again (Esc)")
                    .clicked()
                {
                    self.line = None;
                }
            }
            None => {
                ui.weak("all lines")
                    .on_hover_text("Click the picture to look at one line");
            }
        }
    }

    fn waveform_ui(&mut self, ui: &mut Ui, input: &Input) {
        let analog = input.analog;
        ui.horizontal(|ui| {
            ui.strong("Waveform");
            let label = match (analog, self.wave.mode) {
                (Some(f), WaveformMode::Luma) => f
                    .form
                    .channel_names()
                    .get(self.wave.channel)
                    .copied()
                    .unwrap_or("?")
                    .to_string(),
                (Some(_), _) => "Parade".into(),
                (None, WaveformMode::Luma) => "Luma".into(),
                (None, WaveformMode::Parade) => "R'G'B' parade".into(),
                (None, WaveformMode::YCbCr) => "Y'CbCr parade".into(),
            };
            egui::ComboBox::from_id_salt("waveform-mode")
                .selected_text(label)
                .show_ui(ui, |ui| match analog {
                    Some(f) => {
                        for (i, name) in f.form.channel_names().iter().enumerate() {
                            let on = self.wave.mode == WaveformMode::Luma && self.wave.channel == i;
                            if ui.selectable_label(on, *name).clicked() {
                                self.wave.mode = WaveformMode::Luma;
                                self.wave.channel = i;
                            }
                        }
                        if f.form.channel_count() > 1 {
                            ui.selectable_value(
                                &mut self.wave.mode,
                                WaveformMode::Parade,
                                "Parade",
                            );
                        }
                    }
                    None => {
                        ui.selectable_value(&mut self.wave.mode, WaveformMode::Luma, "Luma");
                        ui.selectable_value(
                            &mut self.wave.mode,
                            WaveformMode::Parade,
                            "R'G'B' parade",
                        );
                        ui.selectable_value(
                            &mut self.wave.mode,
                            WaveformMode::YCbCr,
                            "Y'CbCr parade",
                        );
                    }
                });
            self.line_chip(ui, analog.is_some());
        });
        let mut settings = self.wave;
        settings.line = self.line;
        if analog.is_none() && settings.mode == WaveformMode::Luma {
            settings.channel = 0;
        }
        let key = format!("{:?} {settings:?}", input.identity());
        let fields = input.analog_fields();
        let entry = input.entry.clone();
        let parade_rgb = analog.is_none() && settings.mode == WaveformMode::Parade;
        let (value, texture) = self.wave_memo.get(
            ui.ctx(),
            "mrvs-waveform",
            key,
            input.ready(),
            || match (&input.analog, &entry) {
                (Some(_), _) => waveform(Source::Fields(&fields), &settings),
                (None, Some(e)) => waveform(Source::Frame(e.frame()), &settings),
                (None, None) => Err("no frame yet".into()),
            },
            |w| {
                let band = w.trace.width / w.columns.len().max(1);
                trace_image(&w.trace, |x| {
                    if parade_rgb {
                        PARADE[(x / band.max(1)).min(2)]
                    } else {
                        PHOSPHOR
                    }
                })
            },
        );
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, Color32::BLACK);
        match value {
            Some(Ok(w)) => {
                if let Some(t) = texture {
                    painter.image(t.id(), rect, whole(), Color32::WHITE);
                }
                let font = FontId::monospace(9.0);
                for g in &w.graticule {
                    let y = rect.top() + g.y * rect.height();
                    painter.hline(rect.x_range(), y, Stroke::new(1.0, grid_colour(g.major)));
                    if g.major || w.graticule.len() <= 12 {
                        painter.text(
                            pos2(rect.left() + 2.0, y - 1.0),
                            Align2::LEFT_BOTTOM,
                            &g.label,
                            font.clone(),
                            grid_colour(true),
                        );
                    }
                }
                let n = w.columns.len().max(1);
                for (k, name) in w.columns.iter().enumerate() {
                    let x0 = rect.left() + rect.width() * k as f32 / n as f32;
                    if k > 0 {
                        painter.vline(x0, rect.y_range(), Stroke::new(1.0, grid_colour(false)));
                    }
                    if n > 1 {
                        painter.text(
                            pos2(x0 + rect.width() / n as f32 / 2.0, rect.top() + 2.0),
                            Align2::CENTER_TOP,
                            *name,
                            font.clone(),
                            Color32::LIGHT_GRAY,
                        );
                    }
                }
            }
            Some(Err(e)) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    e,
                    FontId::proportional(12.0),
                    ui.visuals().weak_text_color(),
                );
            }
            None => {}
        }
    }

    fn vectors_ui(&mut self, ui: &mut Ui, input: &Input) {
        let pal = input.analog.is_some_and(|f| {
            matches!(f.form, SignalForm::Composite | SignalForm::SVideo)
                && f.color_system.is_some_and(|s| s.is_pal())
        });
        ui.horizontal(|ui| {
            ui.strong("Vectorscope");
            egui::ComboBox::from_id_salt("vector-bars")
                .selected_text(match self.vector.bars {
                    Bars::Percent75 => "75%",
                    Bars::Percent100 => "100%",
                })
                .width(50.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.vector.bars, Bars::Percent75, "75%")
                        .on_hover_text("Targets for 75% bars (SMPTE, EBU 100/0/75/0)");
                    ui.selectable_value(&mut self.vector.bars, Bars::Percent100, "100%")
                        .on_hover_text("Targets for 100% bars");
                });
            if pal {
                ui.toggle_value(&mut self.vector.pal_both, "±V").on_hover_text(
                    "PAL as received: alternate lines mirrored about U (off: the V-switch undone, +V)",
                );
            }
            egui::ComboBox::from_id_salt("vector-gain")
                .selected_text(format!("×{}", self.vector.gain))
                .width(40.0)
                .show_ui(ui, |ui| {
                    for g in [1.0, 2.0, 5.0] {
                        ui.selectable_value(&mut self.vector.gain, g, format!("×{g}"));
                    }
                });
            self.line_chip(ui, input.analog.is_some());
        });
        let mut settings = self.vector;
        settings.line = self.line;
        let key = format!("{:?} {settings:?}", input.identity());
        let fields = input.analog_fields();
        let entry = input.entry.clone();
        let (value, texture) = self.vector_memo.get(
            ui.ctx(),
            "mrvs-vectorscope",
            key,
            input.ready(),
            || {
                let frame_vectors = |note| {
                    let e = entry.as_ref().ok_or("no frame yet")?;
                    // A frame's rows aren't an analog signal's lines.
                    let s = VectorSettings {
                        line: None,
                        ..settings
                    };
                    vectorscope(Source::Frame(e.frame()), &s).map(|v| (v, note))
                };
                match &input.analog {
                    Some(_) => match vectorscope(Source::Fields(&fields), &settings) {
                        Ok(v) => Ok((v, None)),
                        // SECAM and monochrome: the decoded picture's, if it has colour.
                        Err(_) if entry.is_some() => frame_vectors(Some(
                            "From the decoded picture: this signal has no vector display",
                        )),
                        Err(e) => Err(e),
                    },
                    None => frame_vectors(None),
                }
            },
            |(v, _)| trace_image(&v.trace, |_| PHOSPHOR),
        );
        let avail = ui.available_size();
        let side = avail.x.min(avail.y).max(40.0);
        let (outer, _) = ui.allocate_exact_size(avail, Sense::hover());
        let rect = Rect::from_center_size(outer.center(), vec2(side, side));
        let painter = ui.painter_at(outer);
        painter.rect_filled(rect, 2.0, Color32::BLACK);
        match value {
            Some(Ok((v, note))) => {
                if let Some(t) = texture {
                    painter.image(t.id(), rect, whole(), Color32::WHITE);
                }
                let at = |u: f64, vv: f64| {
                    let (x, y) = v.position(u, vv);
                    pos2(
                        rect.left() + x as f32 * rect.width(),
                        rect.top() + y as f32 * rect.height(),
                    )
                };
                let grid = Stroke::new(1.0, grid_colour(false));
                painter.hline(rect.x_range(), rect.center().y, grid);
                painter.vline(rect.center().x, rect.y_range(), grid);
                let font = FontId::monospace(9.0);
                let box_half = rect.width() * 0.025;
                for t in &v.targets {
                    let p = at(t.u, t.v);
                    painter.rect_stroke(
                        Rect::from_center_size(p, vec2(2.0 * box_half, 2.0 * box_half)),
                        0.0,
                        Stroke::new(1.0, grid_colour(true)),
                        egui::StrokeKind::Middle,
                    );
                    painter.text(
                        p + vec2(box_half + 2.0, -box_half),
                        Align2::LEFT_BOTTOM,
                        t.label,
                        font.clone(),
                        grid_colour(true),
                    );
                }
                for b in &v.burst {
                    painter.line_segment(
                        [rect.center(), at(b.u, b.v)],
                        Stroke::new(1.5, Color32::from_rgb(120, 200, 255)),
                    );
                }
                if let Some(note) = note {
                    painter.text(
                        rect.left_bottom() + vec2(4.0, -4.0),
                        Align2::LEFT_BOTTOM,
                        *note,
                        FontId::proportional(10.0),
                        Color32::LIGHT_GRAY,
                    );
                }
            }
            Some(Err(e)) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    e,
                    FontId::proportional(12.0),
                    ui.visuals().weak_text_color(),
                );
            }
            None => {}
        }
    }

    /// The raster's settings, for the toolbar above it.
    pub fn raster_settings_ui(&mut self, ui: &mut Ui, input: &Input) {
        let Some(format) = input.analog else {
            return;
        };
        let two = input.fields.len() > 1;
        egui::ComboBox::from_id_salt("raster-arrangement")
            .selected_text(match self.raster.arrangement {
                Arrangement::Woven => "Woven",
                Arrangement::Stacked => "Stacked",
                Arrangement::Field(0) => "Field 1",
                Arrangement::Field(_) => "Field 2",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.raster.arrangement, Arrangement::Woven, "Woven")
                    .on_hover_text("Both fields, line by line as on the screen");
                ui.selectable_value(
                    &mut self.raster.arrangement,
                    Arrangement::Stacked,
                    "Stacked",
                )
                .on_hover_text("The first field above the second: the vertical intervals between");
                if two {
                    ui.selectable_value(
                        &mut self.raster.arrangement,
                        Arrangement::Field(0),
                        "Field 1",
                    );
                    ui.selectable_value(
                        &mut self.raster.arrangement,
                        Arrangement::Field(1),
                        "Field 2",
                    );
                }
            });
        let names = format.form.channel_names();
        if names.len() > 1 {
            egui::ComboBox::from_id_salt("raster-channel")
                .selected_text(names[self.raster.channel.min(names.len() - 1)])
                .show_ui(ui, |ui| {
                    for (i, name) in names.iter().enumerate() {
                        ui.selectable_value(&mut self.raster.channel, i, *name);
                    }
                });
        }
        ui.toggle_value(&mut self.raster.dropouts, "Dropouts")
            .on_hover_text("Tint what the deck flagged as dropouts red");
    }

    /// The full raster in `rect`, stretched to it. Returns what's under the pointer, and the line
    /// a click picked.
    pub fn raster_ui(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        input: &Input,
        dim: bool,
    ) -> Option<Probe> {
        let fields = input.analog_fields();
        let mut settings = self.raster;
        settings.max_width = ui.ctx().input(|i| i.max_texture_side).min(RASTER_MAX_WIDTH);
        if fields.len() < 2 && settings.arrangement != Arrangement::Woven {
            settings.arrangement = Arrangement::Woven;
        }
        let key = format!("{:?} {settings:?}", input.identity());
        let (value, texture) = self.raster_memo.get(
            ui.ctx(),
            "mrvs-raster",
            key,
            input.ready(),
            || raster(&fields, &settings),
            |r| ColorImage::from_rgba_unmultiplied([r.width, r.height], &r.rgba),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        let image = match value {
            Some(Ok(image)) => image,
            Some(Err(e)) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    e,
                    FontId::proportional(13.0),
                    ui.visuals().weak_text_color(),
                );
                return None;
            }
            None => return None,
        };
        if let Some(t) = texture {
            let tint = if dim {
                Color32::from_gray(110)
            } else {
                Color32::WHITE
            };
            painter.image(t.id(), rect, whole(), tint);
        }
        let row_y =
            |row: usize| rect.top() + (row as f32 + 0.5) / image.height as f32 * rect.height();
        if let Some(line) = self.line
            && let Some(row) = image.row_of(&fields, line)
        {
            painter.hline(
                rect.x_range(),
                row_y(row),
                Stroke::new(1.0, Color32::from_rgb(255, 210, 60)),
            );
        }
        let response = ui.interact(rect, ui.id().with("raster"), Sense::click());
        let pointer = response.hover_pos()?;
        let x = ((pointer.x - rect.left()) / rect.width() * image.width as f32) as usize;
        let y = ((pointer.y - rect.top()) / rect.height() * image.height as f32) as usize;
        let probe = image.probe(&fields, x.min(image.width - 1), y.min(image.height - 1))?;
        if response.clicked() {
            self.line = Some(probe.line);
        }
        Some(probe)
    }
}

/// `line 21 · 12.30 µs · 0.312 V`, and whether it's a dropout.
pub fn describe_probe(p: &Probe) -> String {
    let mut text = format!("line {} · {:.2} µs · {:.3} V", p.line, p.us, p.volts);
    if p.dropout {
        text.push_str(" · dropout");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_read_plainly() {
        let p = Probe {
            line: 21,
            us: 12.3,
            volts: 0.3124,
            dropout: true,
        };
        assert_eq!(describe_probe(&p), "line 21 · 12.30 µs · 0.312 V · dropout");
    }
}
