//! The preview's audio (#228): a meter strip in the scopes column, and the waveform of a frame
//! when an audio port is what the preview shows. The measuring is
//! `mrvs_frontend::audio_level`'s; this draws it.
//!
//! A meter is one bar per channel of the frame's sample peak, against full scale: green to −18
//! (line-up), yellow to −6, red above, and a clip light at full scale. A tick holds the peak of
//! the last 400 ms, and `M` reads their momentary loudness. Analog ports read in dBu, their full
//! scale the alignment's. A limit a module declares (a tape's MOL) is a labelled red tick, the
//! bar red above it.

use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use mrvs_core::graph::NodeId;
use mrvs_core::module::AudioLimit;
use mrvs_core::signal::Signal;
use mrvs_frontend::audio_level::{Reading, db, limits_for};
use mrvs_frontend::preview::AudioView;

/// The bottom of a meter, in dB against full scale.
const FLOOR_DB: f64 = -60.0;
/// Where the bar turns yellow, and red.
const LINE_UP_DB: f64 = -18.0;
const RED_DB: f64 = -6.0;
const TICKS_DB: [f64; 8] = [0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0];

const GREEN: Color32 = Color32::from_rgb(70, 190, 90);
const YELLOW: Color32 = Color32::from_rgb(230, 200, 60);
const RED: Color32 = Color32::from_rgb(235, 70, 60);
const OFF: Color32 = Color32::from_rgb(60, 30, 30);

/// Each view's reading, with the limits that apply to it from `limits` (the live check's).
pub fn readings(
    graph: &mrvs_core::graph::Graph,
    views: &[AudioView],
    limits: &[(NodeId, AudioLimit)],
) -> Vec<Reading> {
    views
        .iter()
        .map(|v| v.reading(&limits_for(graph, limits, v.node, v.port)))
        .collect()
}

/// The meters, side by side, filling `ui`'s height.
pub fn strip(ui: &mut Ui, views: &[AudioView], readings: &[Reading], dim: bool) {
    ui.strong("Audio levels");
    if views.is_empty() {
        ui.weak("No audio here");
        return;
    }
    ui.horizontal_top(|ui| {
        for (view, reading) in views.iter().zip(readings) {
            ui.vertical(|ui| meter(ui, view, reading, dim));
        }
    });
}

fn y_of(rect: Rect, db_fs: f64) -> f32 {
    let t = ((db_fs.clamp(FLOOR_DB, 0.0) - FLOOR_DB) / -FLOOR_DB) as f32;
    rect.bottom() - t * rect.height()
}

/// A short name for a limit's tick: `MOL`, or `limit`.
fn tick_name(name: &str) -> &'static str {
    if name.contains("MOL") { "MOL" } else { "limit" }
}

fn meter(ui: &mut Ui, view: &AudioView, reading: &Reading, dim: bool) {
    let scale = reading.scale;
    ui.label(egui::RichText::new(&view.label).small())
        .on_hover_text(format!("{} ({})", view.label, scale.unit()));
    let channels = reading.peak.len().max(1);
    let (bar_w, gap, ruler) = (12.0, 4.0, 34.0);
    let width = ruler + channels as f32 * (bar_w + gap) + 30.0;
    // What is left under the label, less the loudness line: never more, so the panel keeps its size.
    let height = (ui.available_height() - 28.0).clamp(24.0, 400.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let lamp = 6.0;
    let bars = Rect::from_min_max(
        pos2(rect.left() + ruler, rect.top() + lamp + 3.0),
        pos2(
            rect.left() + ruler + channels as f32 * (bar_w + gap),
            rect.bottom(),
        ),
    );
    let text = ui.visuals().weak_text_color();
    for d in TICKS_DB {
        let y = y_of(bars, d);
        painter.line_segment(
            [pos2(bars.left() - 4.0, y), pos2(bars.left() - 1.0, y)],
            Stroke::new(1.0, text),
        );
        let label = match scale.analog {
            Some((_, fs_dbu)) => format!("{:+.0}", d + fs_dbu),
            None => format!("{d:.0}"),
        };
        painter.text(
            pos2(bars.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::monospace(9.0),
            text,
        );
    }
    // The bar is red from the lowest limit under −6 dB up.
    let red_from = reading
        .limits
        .iter()
        .map(|l| db(l.at))
        .fold(RED_DB, f64::min);
    let fade = |c: Color32| if dim { c.gamma_multiply(0.5) } else { c };
    for c in 0..channels {
        let x = bars.left() + c as f32 * (bar_w + gap);
        let bar = Rect::from_min_max(pos2(x, bars.top()), pos2(x + bar_w, bars.bottom()));
        painter.rect_filled(bar, 0.0, Color32::from_gray(25));
        let peak = db(reading.peak.get(c).copied().unwrap_or(0.0));
        for (from, to, colour) in [
            (FLOOR_DB, LINE_UP_DB, GREEN),
            (LINE_UP_DB, red_from.max(LINE_UP_DB), YELLOW),
            (red_from, 0.0, RED),
        ] {
            let top = peak.min(to);
            if top > from {
                let seg = Rect::from_min_max(
                    pos2(bar.left(), y_of(bars, top)),
                    pos2(bar.right(), y_of(bars, from)),
                );
                painter.rect_filled(seg, 0.0, fade(colour));
            }
        }
        let hold = db(reading.hold.get(c).copied().unwrap_or(0.0));
        if hold > FLOOR_DB {
            let y = y_of(bars, hold);
            painter.line_segment(
                [pos2(bar.left(), y), pos2(bar.right(), y)],
                Stroke::new(2.0, Color32::from_gray(230)),
            );
        }
        let over = reading.over.get(c).copied().unwrap_or(0) > 0;
        let light = Rect::from_min_size(pos2(bar.left(), rect.top()), vec2(bar_w, lamp));
        painter.rect_filled(light, 1.0, if over { RED } else { OFF });
    }
    for l in &reading.limits {
        let y = y_of(bars, db(l.at));
        painter.line_segment(
            [pos2(bars.left() - 2.0, y), pos2(bars.right() + 2.0, y)],
            Stroke::new(1.5, RED),
        );
        painter.text(
            pos2(bars.right() + 4.0, y),
            Align2::LEFT_CENTER,
            tick_name(&l.name),
            FontId::proportional(9.0),
            RED,
        );
    }
    let peak = reading.peak.iter().copied().fold(0.0, f64::max);
    let mut tip = format!("Frame peak {}", scale.label(db(peak)));
    let over: u64 = reading.over.iter().sum();
    if over > 0 {
        tip += &format!("\n{over} samples at or over full scale");
    }
    for l in &reading.limits {
        tip += &format!(
            "\n{}: {}{}",
            l.name,
            scale.label(db(l.at)),
            if l.over > 0 {
                ", passed in this frame"
            } else {
                ""
            }
        );
    }
    response.on_hover_text(tip);
    let m = match reading.momentary {
        Some(m) if m.is_finite() => ui.monospace(format!("M {m:.1} LUFS")),
        Some(_) => ui.monospace("M silent"),
        None => ui
            .weak(egui::RichText::new("M —").monospace())
            .on_hover_text("Momentary loudness needs 400 ms of audio before this frame: step on"),
    };
    m.on_hover_text("Momentary loudness: the 400 ms ending with this frame (EBU R128)");
}

/// The frame's samples, per channel in its own lane: a min/max per pixel column, full scale
/// marked, and samples at or over it in red.
pub fn waveform(ui: &Ui, rect: Rect, view: &AudioView, reading: &Reading, dim: bool) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::BLACK);
    let channels: Vec<Vec<f32>> = {
        let mut joined: Vec<Vec<f32>> = Vec::new();
        for b in &view.blocks {
            let chans = match &**b {
                Signal::DigitalAudio(b) => b.channels(),
                Signal::AnalogAudio(b) => b.channels(),
                _ => continue,
            };
            joined.resize_with(chans.len().max(joined.len()), Vec::new);
            for (j, c) in joined.iter_mut().zip(chans) {
                j.extend_from_slice(c);
            }
        }
        joined
    };
    if channels.is_empty() {
        return;
    }
    let scale = reading.scale;
    let inv = (1.0 / scale.full_scale) as f32;
    // Room for an analog line over full scale.
    let range = 1.25_f32;
    let lane_h = rect.height() / channels.len() as f32;
    let trace = if dim {
        Color32::from_rgb(90, 130, 100)
    } else {
        Color32::from_rgb(170, 255, 180)
    };
    let grid = Color32::from_gray(70);
    for (c, samples) in channels.iter().enumerate() {
        let lane = Rect::from_min_size(
            pos2(rect.left(), rect.top() + c as f32 * lane_h),
            vec2(rect.width(), lane_h),
        );
        let mid = lane.center().y;
        let half = lane_h * 0.5 * 0.92;
        let y = |v: f32| mid - (v / range).clamp(-1.0, 1.0) * half;
        painter.line_segment(
            [pos2(lane.left(), mid), pos2(lane.right(), mid)],
            Stroke::new(1.0, Color32::from_gray(45)),
        );
        for fs in [1.0, -1.0] {
            painter.line_segment(
                [pos2(lane.left(), y(fs)), pos2(lane.right(), y(fs))],
                Stroke::new(1.0, grid),
            );
        }
        let columns = lane.width().max(1.0) as usize;
        let over_at = scale.over_at as f32;
        for x in 0..columns {
            let a = x * samples.len() / columns;
            let b = ((x + 1) * samples.len() / columns)
                .max(a + 1)
                .min(samples.len());
            if a >= b {
                continue;
            }
            let (lo, hi) = samples[a..b]
                .iter()
                .fold((f32::MAX, f32::MIN), |(lo, hi), &s| {
                    (lo.min(s * inv), hi.max(s * inv))
                });
            let colour = if hi >= over_at || -lo >= over_at {
                RED
            } else {
                trace
            };
            let px = lane.left() + x as f32 + 0.5;
            painter.line_segment(
                [pos2(px, y(hi)), pos2(px, y(lo).max(y(hi) + 1.0))],
                Stroke::new(1.0, colour),
            );
        }
        let peak = reading.peak.get(c).copied().unwrap_or(0.0);
        painter.text(
            lane.left_top() + vec2(6.0, 4.0),
            Align2::LEFT_TOP,
            format!("ch {}  peak {}", c + 1, scale.label(db(peak))),
            FontId::monospace(11.0),
            Color32::from_gray(200),
        );
    }
    painter.text(
        rect.right_top() + vec2(-6.0, 4.0),
        Align2::RIGHT_TOP,
        &view.label,
        FontId::proportional(12.0),
        Color32::from_gray(200),
    );
}
