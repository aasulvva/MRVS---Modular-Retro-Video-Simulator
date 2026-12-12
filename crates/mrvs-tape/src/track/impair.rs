//! The tape's condition and the deck's mechanics: dropouts, time-base error, the head switch,
//! tracking, head wear and clogging.
//!
//! Everything but the clog is a function of the absolute line, seeded per field and line, so a
//! slice of a render is that part of the whole render. The clog is a chain over fields (a head
//! stays clogged for a while), started afresh wherever the fields stop being consecutive.

use mrvs_core::module::Seeder;
use mrvs_dsp::noise::{gaussian_pair, uniform};
use mrvs_dsp::transport::Transport;

use super::Lines;
use super::head::HeadModel;

/// Seeder streams ("TD", "TT", "TC").
pub(crate) const DROPOUT_STREAM: u32 = 0x5444;
pub(crate) const TIMEBASE_STREAM: u32 = 0x5454;
pub(crate) const CLOG_STREAM: u32 = 0x5443;

/// The share of the field at its top and bottom (the tape's edges) that edge damage hits.
const EDGE_SHARE: f64 = 0.06;
/// The spread of dropout lengths (σ of the log), and the longest, in lines.
const DROPOUT_SPREAD: f64 = 0.9;
const DROPOUT_MAX_LINES: f64 = 4.0;
/// A dropout's depth: between these many dB below the RF.
const DROPOUT_DB: (f64, f64) = (15.0, 40.0);
/// The ramp either side of a dropout, s.
const DROPOUT_RAMP_S: f64 = 0.1e-6;
/// Wow and flutter: (Hz, share of the peak) of the servo's and the tape path's components.
const WOW: [(f64, f64); 3] = [(0.7, 0.6), (3.1, 0.3), (11.3, 0.1)];
/// The time constant of the deck's chroma APC, lines.
const APC_LINES: f64 = 4.0;
/// How long a clog lasts on average, s.
const CLOG_EPISODE_S: f64 = 0.5;
/// What a clogged head still reads.
pub(crate) const CLOG_GAIN: f32 = 0.01;

/// The shape of the deck's speed fluctuations for the generation tagged `generation_tag` (see
/// [`generation_tag`](super::generation_tag)), unscaled: the video reads it as a timing error
/// ([`Condition::wow_us`]), the linear audio track as wow and flutter, so the two move together.
/// The phases are fixed for the whole tape (not a field's): drawn from a generator no field uses.
pub(crate) fn transport(seeder: &Seeder, generation_tag: u32) -> Transport {
    let mut rng = seeder
        .stream(TIMEBASE_STREAM | generation_tag)
        .field_rng(u64::MAX);
    let phases: Vec<f64> = WOW.iter().map(|_| f64::from(uniform(&mut rng))).collect();
    Transport::new(&WOW, &phases)
}

/// The tape's condition and the deck's mechanical errors. The default is a perfect tape on a
/// perfect deck: nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Condition {
    /// Dropouts per second (Poisson), and their median length, µs (log-normal).
    pub dropouts_per_s: f64,
    pub dropout_us: f64,
    /// Extra dropouts at the tape's edges (the top and bottom of the picture), as a multiple of
    /// the rate there.
    pub edge_damage: f64,
    /// Line-to-line timing jitter of the drum, r.m.s. ns.
    pub jitter_ns: f64,
    /// Wow and flutter of the tape's speed as a timing error, peak µs.
    pub wow_us: f64,
    /// The timing jump at the head switch (the lines after it), µs.
    pub switch_skew_us: f64,
    /// The head switch's transient (the RF is lost while the heads change), µs.
    pub switch_transient_us: f64,
    /// Tape tension: the timing error grows by this along each field, µs.
    pub tension_us: f64,
    /// Tracking error, in track widths (the sign picks the side), at the middle of the field,
    /// and how much it changes from there to the top and bottom (a slant: one end worse).
    pub tracking: f64,
    pub tracking_slant: f64,
    /// Head wear, 0 (new) to 1 (worn out): more spacing and a longer gap than the equaliser
    /// expects.
    pub head_wear: f64,
    /// The share of the time one head is clogged, 0 to 1.
    pub clog: f64,
}

impl Condition {
    /// The head model worn by `head_wear`.
    pub(crate) fn worn(&self, head: &HeadModel) -> HeadModel {
        HeadModel {
            gap_um: head.gap_um + 0.15 * head.wear_scale * self.head_wear,
            spacing_um: head.spacing_um + 0.25 * head.wear_scale * self.head_wear,
            ..head.clone()
        }
    }
}

/// What the tape and the deck do to one field.
pub(crate) struct FieldImpairments {
    /// The deck's own timing error of each line, s (positive: late).
    pub timing_s: Vec<f64>,
    /// The chroma's hue error each line, turns: what the APC doesn't follow of the timing.
    pub hue_turns: Vec<f64>,
    /// The main track's gain per RF sample (`None`: 1).
    pub main: Option<Vec<f32>>,
    /// The off-track gain per RF sample: how much of the neighbouring track the head reads
    /// from mistracking (`None`: none).
    pub off_track: Option<Vec<f32>>,
    /// The dropouts the deck's detector sees, as RF sample ranges over the field.
    pub dropouts: Vec<std::ops::Range<usize>>,
}

pub(crate) struct Impairments {
    condition: Condition,
    /// The RF's sample rate and line rate, Hz.
    fs: f64,
    f_h: f64,
    fields_per_s: f64,
    /// The colour-under frequency, Hz (0: none, as on direct FM).
    f_under: f64,
    /// The head switch, lines before the end of the field.
    switch_before_end: f64,
    /// The guard band between the tracks, as a fraction of the track's width (0: none).
    guard: f64,
    /// The clog chain: the last field it decided, and whether head 1 was clogged.
    clog: Option<(u64, bool)>,
    generation_tag: u32,
}

impl Impairments {
    pub fn new(
        condition: &Condition,
        fs: f64,
        spl: usize,
        frame_lines: u32,
        f_under_per_line: f64,
        switch_before_end: f64,
        generation_tag: u32,
    ) -> Impairments {
        let f_h = fs / spl as f64;
        Impairments {
            condition: condition.clone(),
            fs,
            f_h,
            fields_per_s: f_h / (f64::from(frame_lines) / 2.0),
            f_under: f_under_per_line * f_h,
            switch_before_end,
            guard: 0.0,
            clog: None,
            generation_tag,
        }
    }

    fn seeder(&self, seeder: &Seeder, stream: u32) -> Seeder {
        seeder.stream(stream | self.generation_tag)
    }

    /// With a guard band `guard` track widths wide between the tracks.
    pub fn with_guard(self, guard: f64) -> Impairments {
        Impairments { guard, ..self }
    }

    pub fn field(&mut self, lines: &Lines, seeder: &Seeder) -> FieldImpairments {
        let c = &self.condition;
        let spl = lines.spl;
        let count = lines.count();
        let len = count * spl;
        let switch = ((count as f64 - self.switch_before_end).max(0.0) * spl as f64) as usize;
        let timing_s = self.timing(lines, seeder, switch);
        let hue_turns = self.apc_residual(&timing_s);

        let mut main: Option<Vec<f32>> = None;
        let mut gain = |g: &mut dyn FnMut(&mut [f32])| {
            g(main.get_or_insert_with(|| vec![1.0; len]));
        };
        // Dropouts: the RF envelope down to a residual, with soft edges.
        let dropouts = self.dropouts(lines, seeder);
        let ramp = (DROPOUT_RAMP_S * self.fs).max(1.0);
        for (span, depth) in &dropouts {
            gain(&mut |m: &mut [f32]| {
                let lo = span.start.saturating_sub(ramp as usize);
                let hi = (span.end + ramp as usize).min(len);
                for (i, v) in m.iter_mut().enumerate().take(hi).skip(lo) {
                    // Distance into the dropout, in ramps: 0 outside, 1 in its core.
                    let d = if i < span.start {
                        1.0 - (span.start - i) as f64 / ramp
                    } else if i >= span.end {
                        1.0 - (i + 1 - span.end) as f64 / ramp
                    } else {
                        1.0
                    };
                    let w = 0.5 - 0.5 * libm::cos(core::f64::consts::PI * d.clamp(0.0, 1.0));
                    *v *= (1.0 - (1.0 - depth) * w) as f32;
                }
            });
        }
        // The head switch's transient.
        let transient = (c.switch_transient_us * 1e-6 * self.fs) as usize;
        if transient > 0 && switch < len {
            gain(&mut |m: &mut [f32]| {
                m[switch..(switch + transient).min(len)].fill(0.0);
            });
        }
        // Tracking: the head moves off its track by x track pitches (track and guard band),
        // linearly down the field. The head, a track wide, keeps 1 − d of its own track (d in
        // track widths) and reads d − guard of the neighbour's, past the guard band: with no
        // guard band 1 − x and x.
        let mut off_track = None;
        if c.tracking != 0.0 || c.tracking_slant != 0.0 {
            let (t, slant, g) = (c.tracking, c.tracking_slant, self.guard);
            let d = |i: usize| {
                (t + slant * (2.0 * i as f64 / len as f64 - 1.0))
                    .abs()
                    .min(1.0)
                    * (1.0 + g)
            };
            gain(&mut |m: &mut [f32]| {
                m.iter_mut()
                    .enumerate()
                    .for_each(|(i, v)| *v *= (1.0 - d(i)).max(0.0) as f32);
            });
            let mut off: Vec<f32> = (0..len)
                .map(|i| (d(i) - g).clamp(0.0, 1.0) as f32)
                .collect();
            // A dropout is a hole across the tape: the neighbour's signal goes with it.
            if !dropouts.is_empty() {
                for (o, d) in off.iter_mut().zip(dropout_only(len, &dropouts)) {
                    *o *= d;
                }
            }
            off_track = Some(off);
        }
        // Clogging: one head (1) reads next to nothing for a while.
        if self.clogged(lines, seeder) && lines.head == 1 {
            gain(&mut |m: &mut [f32]| m.iter_mut().for_each(|v| *v *= CLOG_GAIN));
        }
        FieldImpairments {
            timing_s,
            hue_turns,
            main,
            off_track,
            dropouts: dropouts.into_iter().map(|(s, _)| s).collect(),
        }
    }

    /// The transport's fluctuations, as [`transport`] gives them for this generation.
    pub fn transport(&self, seeder: &Seeder) -> Transport {
        transport(seeder, self.generation_tag)
    }

    /// The deck's timing error of each line, s.
    fn timing(&self, lines: &Lines, seeder: &Seeder, switch: usize) -> Vec<f64> {
        let c = &self.condition;
        let count = lines.count();
        let mut out = vec![0.0; count];
        let tb = self.seeder(seeder, TIMEBASE_STREAM);
        let transport = self.transport(seeder);
        for (n, t) in out.iter_mut().enumerate() {
            let time = lines.abs(n) as f64 / self.f_h;
            let mut tau = 0.0;
            if c.wow_us != 0.0 {
                tau += c.wow_us * 1e-6 * transport.shape(time);
            }
            if c.jitter_ns != 0.0 {
                let mut rng = tb.rng(lines.field.field_index(), n as u32);
                tau += c.jitter_ns * 1e-9 * f64::from(gaussian_pair(&mut rng).0);
            }
            tau += c.tension_us * 1e-6 * ((n as f64 + 0.5) / count as f64 - 0.5);
            if n * lines.spl >= switch {
                tau += c.switch_skew_us * 1e-6;
            }
            *t = tau;
        }
        out
    }

    /// The hue error the APC leaves: the AFC and APC follow the timing error (from each line's
    /// sync and burst) as a one-pole loop of [`APC_LINES`], so the colour-under carrier's phase
    /// error f·(τ − loop) stays on the line. Line-to-line jitter is mostly left; slow wander
    /// is followed.
    fn apc_residual(&self, timing_s: &[f64]) -> Vec<f64> {
        let Some(&first) = timing_s.first() else {
            return Vec::new();
        };
        let mut apc = first;
        timing_s
            .iter()
            .map(|&tau| {
                apc += (tau - apc) / APC_LINES;
                -self.f_under * (tau - apc)
            })
            .collect()
    }

    /// The field's dropouts, as RF sample ranges with their depth (the residual amplitude).
    fn dropouts(&self, lines: &Lines, seeder: &Seeder) -> Vec<(std::ops::Range<usize>, f64)> {
        let c = &self.condition;
        if c.dropouts_per_s <= 0.0 || c.dropout_us <= 0.0 {
            return Vec::new();
        }
        let len = lines.count() * lines.spl;
        let mut rng = self
            .seeder(seeder, DROPOUT_STREAM)
            .field_rng(lines.field.field_index());
        let edge = c.edge_damage.max(0.0);
        let mean = c.dropouts_per_s / self.fields_per_s * (1.0 + edge);
        let count = poisson(&mut rng, mean);
        let longest = DROPOUT_MAX_LINES * lines.spl as f64;
        (0..count)
            .map(|_| {
                let at_edge = f64::from(uniform(&mut rng)) * (1.0 + edge) >= 1.0;
                let u = f64::from(uniform(&mut rng));
                let pos = if at_edge {
                    // The top or the bottom share of the field.
                    let p = u * 2.0 * EDGE_SHARE;
                    if p < EDGE_SHARE {
                        p
                    } else {
                        1.0 - (p - EDGE_SHARE)
                    }
                } else {
                    u
                };
                let start = ((pos * len as f64) as usize).min(len - 1);
                let g = f64::from(gaussian_pair(&mut rng).0);
                let length = (c.dropout_us * 1e-6 * self.fs * libm::exp(DROPOUT_SPREAD * g))
                    .clamp(1.0, longest) as usize;
                let db =
                    DROPOUT_DB.0 + (DROPOUT_DB.1 - DROPOUT_DB.0) * f64::from(uniform(&mut rng));
                (
                    start..(start + length).min(len),
                    libm::pow(10.0, -db / 20.0),
                )
            })
            .collect()
    }

    /// Whether head 1 is clogged during this field.
    pub fn clogged(&mut self, lines: &Lines, seeder: &Seeder) -> bool {
        let stream = self.seeder(seeder, CLOG_STREAM);
        clog_state(
            self.condition.clog,
            self.fields_per_s,
            &stream,
            &mut self.clog,
            lines.field.field_index(),
        )
    }
}

/// Whether head 1 is clogged in field `field`: a two-state chain over fields that spends
/// `share` of the time clogged, in episodes of about [`CLOG_EPISODE_S`]. `stream` is the
/// generation's [`CLOG_STREAM`] seeder and `last` the chain's last (field, state), started
/// afresh in the steady state wherever the fields stop being consecutive. The Hi-Fi audio
/// runs the same chain, so it clogs with the picture.
pub(crate) fn clog_state(
    share: f64,
    fields_per_s: f64,
    stream: &Seeder,
    last: &mut Option<(u64, bool)>,
    field: u64,
) -> bool {
    let share = share.clamp(0.0, 0.99);
    if share <= 0.0 {
        return false;
    }
    let p_off = (1.0 / (CLOG_EPISODE_S * fields_per_s)).min(1.0);
    let p_on = (p_off * share / (1.0 - share)).min(1.0);
    let previous = match *last {
        Some((f, state)) if f + 1 == field => state,
        Some((f, state)) if f == field => return state,
        _ => {
            // Start in the chain's steady state.
            let mut rng = stream.field_rng(field);
            let state = f64::from(uniform(&mut rng)) < share;
            *last = Some((field, state));
            return state;
        }
    };
    let mut rng = stream.field_rng(field);
    let u = f64::from(uniform(&mut rng));
    let state = if previous { u >= p_off } else { u < p_on };
    *last = Some((field, state));
    state
}

/// The dropouts' envelope alone (their cores).
fn dropout_only(len: usize, dropouts: &[(std::ops::Range<usize>, f64)]) -> Vec<f32> {
    let mut env = vec![1.0f32; len];
    for (span, depth) in dropouts {
        env[span.clone()].fill(*depth as f32);
    }
    env
}

/// A Poisson sample (Knuth's method; the means here are small).
fn poisson(rng: &mut mrvs_core::module::Rng, mean: f64) -> usize {
    if mean <= 0.0 {
        return 0;
    }
    if mean > 200.0 {
        // Normal approximation.
        let g = f64::from(gaussian_pair(rng).0);
        return (mean + libm::sqrt(mean) * g).round().max(0.0) as usize;
    }
    let limit = libm::exp(-mean);
    let mut p = 1.0;
    let mut k = 0;
    loop {
        p *= f64::from(uniform(rng)).max(1e-12);
        if p <= limit {
            return k;
        }
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::graph::NodeId;
    use mrvs_core::signal::{AnalogField, AnalogFormat};
    use mrvs_core::standards::ColorSystem;

    use super::*;

    /// The main and off-track gains of one field with tracking error `tracking` (no slant) and
    /// guard band `guard` (fraction of the track).
    fn gains(tracking: f64, guard: f64) -> (Vec<f32>, Vec<f32>) {
        let format = AnalogFormat::composite(ColorSystem::Pal, 1);
        let field = AnalogField::new(format, 0).unwrap();
        let spl = format.samples_per_line().unwrap() as usize;
        let condition = Condition {
            tracking,
            ..Condition::default()
        };
        let mut imp =
            Impairments::new(&condition, 13.5e6, spl, 625, 40.0, 6.5, 0).with_guard(guard);
        let lines = Lines {
            field: &field,
            spl,
            head: 0,
        };
        let f = imp.field(&lines, &Seeder::new(1, NodeId(1)));
        (f.main.unwrap(), f.off_track.unwrap())
    }

    /// Without a guard band the head keeps 1 − x of its track and reads x of the neighbour's,
    /// exactly as before guard bands; with one, a small error only loses level.
    #[test]
    fn guard_band_tracking() {
        for x in [0.1, 0.37, 0.8, 1.0] {
            let (main, off) = gains(x, 0.0);
            assert!(main.iter().all(|&m| m == (1.0 - x) as f32), "{x}");
            assert!(off.iter().all(|&o| o == x as f32), "{x}");
        }
        // A guard half a track wide: 0.2 pitches is 0.3 tracks, all of it in the guard band.
        let (main, off) = gains(0.2, 0.5);
        assert!(main.iter().all(|&m| (m - 0.7).abs() < 1e-6));
        assert!(off.iter().all(|&o| o == 0.0));
        // 0.6 pitches: 0.9 tracks off, 0.4 of them over the neighbour.
        let (main, off) = gains(0.6, 0.5);
        assert!(main.iter().all(|&m| (m - 0.1).abs() < 1e-6));
        assert!(off.iter().all(|&o| (o - 0.4).abs() < 1e-6));
    }
}
