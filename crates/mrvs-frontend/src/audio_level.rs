//! Measuring audio levels: sample peaks against full scale, samples at or over it, the limits
//! modules declare ([`AudioLimit`]: a tape's maximum output level, say) and loudness after
//! BS.1770 / EBU R128. The render report and the preview's meters both read it.
//!
//! Levels are in dB against full scale. For `[DIGITAL-AUDIO]` that is ±1.0 and the labels are
//! dBFS. For `[ANALOG-AUDIO]` it is where an ADC at the stream's alignment would clip (EBU R68,
//! +18 dBu, when the stream carries none): the labels are dBu, and the level can read over
//! full scale, since an analog line has headroom.

use std::fmt;

use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{AudioLimit, PortRef};
use mrvs_core::signal::{Alignment, AudioClock, Signal, SignalFormat};
use mrvs_dsp::loudness::Loudness;

/// Integrated loudness over this, in LUFS, is hot: louder than streaming services play (−14).
pub const HOT_LUFS: f64 = -14.0;
/// A peak over this, in dB against full scale, is hot: no room left for a lossy encoder.
pub const HOT_PEAK_DB: f64 = -1.0;
/// Integrated loudness under this, in LUFS, is quiet: 13 LU under R128's −23 target.
pub const QUIET_LUFS: f64 = -36.0;
/// How many places with samples over full scale a meter remembers the time of.
const PLACES_KEPT: usize = 8;

/// The dB of an amplitude ratio (−∞ for 0).
pub fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// What full scale is on a port, and how its levels are labelled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    /// Full scale in the port's sample units.
    pub full_scale: f64,
    /// The fraction of full scale at or over which a sample counts: `1 − lsb` for digital,
    /// since a converter clips one step short of +1; 1 for analog.
    pub over_at: f64,
    /// For analog, the alignment full scale is taken from, and its level in dBu.
    pub analog: Option<(Alignment, f64)>,
}

impl Scale {
    /// The scale of an audio format; `None` for anything else.
    pub fn of(format: &SignalFormat) -> Option<Scale> {
        match format {
            SignalFormat::DigitalAudio(f) => Some(Scale {
                full_scale: 1.0,
                over_at: 1.0 - f.lsb(),
                analog: None,
            }),
            SignalFormat::AnalogAudio(f) => {
                let alignment = f.alignment.unwrap_or_default();
                Some(Scale {
                    full_scale: alignment.full_scale_peak_volts(),
                    over_at: 1.0,
                    analog: Some((alignment, alignment.full_scale_dbu())),
                })
            }
            _ => None,
        }
    }

    /// `dBFS` or `dBu`.
    pub fn unit(&self) -> &'static str {
        if self.analog.is_some() { "dBu" } else { "dBFS" }
    }

    /// A level in dB against full scale, in the port's unit: `-6.0 dBFS`, `+12.0 dBu`.
    pub fn label(&self, db_fs: f64) -> String {
        if db_fs == f64::NEG_INFINITY {
            return "silent".into();
        }
        match self.analog {
            Some((_, fs_dbu)) => format!("{:+.1} dBu", db_fs + fs_dbu),
            None => format!("{db_fs:.1} dBFS"),
        }
    }

    /// A port limit's sine peak (port units) as a fraction of full scale.
    pub fn fraction(&self, peak: f64) -> f64 {
        peak / self.full_scale
    }
}

/// One audio block's levels.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockLevel {
    /// Per channel, the sample peak as a fraction of full scale.
    pub peak: Vec<f64>,
    /// Per channel, the samples at or over full scale.
    pub over: Vec<u64>,
}

impl BlockLevel {
    /// The levels of `signal`, an audio block; `None` for anything else.
    pub fn of(signal: &Signal, scale: &Scale) -> Option<BlockLevel> {
        let channels = audio_channels(signal)?.2;
        let inv = 1.0 / scale.full_scale;
        let (peak, over) = channels
            .iter()
            .map(|c| {
                c.iter().fold((0.0_f64, 0u64), |(p, n), &x| {
                    let a = f64::from(x).abs() * inv;
                    (p.max(a), n + u64::from(a >= scale.over_at))
                })
            })
            .unzip();
        Some(BlockLevel { peak, over })
    }
}

/// An audio block's sample rate, first sample and channels.
fn audio_channels(signal: &Signal) -> Option<(u32, u64, &[Vec<f32>])> {
    let at = |c: &AudioClock, first, channels| (c.sample_rate, first, channels);
    match signal {
        Signal::DigitalAudio(b) => Some(at(b.clock(), b.first_sample(), b.channels())),
        Signal::AnalogAudio(b) => Some(at(b.clock(), b.first_sample(), b.channels())),
        _ => None,
    }
}

/// The limits a meter on output `port` of `node` shows: the node's own limits on that port, and
/// the input limits of every node it feeds, on the inputs it feeds.
pub fn limits_for(
    graph: &Graph,
    limits: &[(NodeId, AudioLimit)],
    node: NodeId,
    port: usize,
) -> Vec<AudioLimit> {
    limits
        .iter()
        .filter(|(n, l)| {
            (*n == node && l.port == PortRef::Output(port))
                || graph.edges().iter().any(|e| {
                    e.from == node
                        && e.from_port == port
                        && e.to == *n
                        && l.port == PortRef::Input(e.to_port)
                })
        })
        .map(|(_, l)| l.clone())
        .collect()
}

/// How a measured stream did, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Samples at or over full scale.
    Clips,
    /// Over a limit a module declared (a tape's maximum output level).
    OverLimit,
    /// Integrated loudness over [`HOT_LUFS`] or a peak over [`HOT_PEAK_DB`].
    Hot,
    /// Integrated loudness under [`QUIET_LUFS`].
    Quiet,
    /// Nothing but zeros.
    Silent,
    Fine,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Clips => "Clips",
            Verdict::OverLimit => "Too hot for the tape",
            Verdict::Hot => "Hot",
            Verdict::Quiet => "Quiet",
            Verdict::Silent => "Silent",
            Verdict::Fine => "Fine",
        })
    }
}

/// A limit a meter watches, with how far the stream went past it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitLevel {
    pub name: String,
    /// The limit as a fraction of full scale.
    pub at: f64,
    /// The samples over it.
    pub over: u64,
}

/// A running measurement of one audio stream, fed its blocks in order.
#[derive(Debug, Clone)]
pub struct LevelMeter {
    scale: Scale,
    limits: Vec<LimitLevel>,
    loudness: Option<Loudness>,
    scratch: Vec<Vec<f32>>,
    /// Per channel, the sample peak as a fraction of full scale.
    peak: Vec<f64>,
    /// Sample instants (any channel) at or over full scale, and the runs of them.
    over: u64,
    runs: u64,
    in_run: bool,
    /// When the first runs start, in seconds.
    places: Vec<f64>,
}

impl LevelMeter {
    /// A meter at `scale`, also watching `limits` (in the port's units).
    pub fn new(scale: Scale, limits: &[AudioLimit]) -> LevelMeter {
        LevelMeter {
            scale,
            limits: limits
                .iter()
                .map(|l| LimitLevel {
                    name: l.name.clone(),
                    at: scale.fraction(l.peak),
                    over: 0,
                })
                .collect(),
            loudness: None,
            scratch: Vec::new(),
            peak: Vec::new(),
            over: 0,
            runs: 0,
            in_run: false,
            places: Vec::new(),
        }
    }

    pub fn scale(&self) -> &Scale {
        &self.scale
    }

    /// Feeds the next block of the stream; anything but audio is ignored.
    pub fn push(&mut self, signal: &Signal) {
        let Some((rate, first, channels)) = audio_channels(signal) else {
            return;
        };
        if channels.is_empty() {
            return;
        }
        let rate = f64::from(rate);
        let loudness = self
            .loudness
            .get_or_insert_with(|| Loudness::new(rate, channels.len()));
        if loudness.channels() != channels.len() {
            return;
        }
        let inv = 1.0 / self.scale.full_scale;
        if self.peak.len() < channels.len() {
            self.peak.resize(channels.len(), 0.0);
        }
        let len = channels[0].len();
        for i in 0..len {
            let mut most = 0.0_f64;
            for (c, ch) in channels.iter().enumerate() {
                let a = f64::from(ch[i]).abs() * inv;
                self.peak[c] = self.peak[c].max(a);
                most = most.max(a);
            }
            for l in &mut self.limits {
                l.over += u64::from(most > l.at);
            }
            if most >= self.scale.over_at {
                self.over += 1;
                if !self.in_run {
                    self.runs += 1;
                    if self.places.len() < PLACES_KEPT {
                        self.places.push((first + i as u64) as f64 / rate);
                    }
                }
                self.in_run = true;
            } else {
                self.in_run = false;
            }
        }
        if self.scale.analog.is_some() {
            self.scratch.resize_with(channels.len(), Vec::new);
            for (s, ch) in self.scratch.iter_mut().zip(channels) {
                s.clear();
                s.extend(ch.iter().map(|&x| (f64::from(x) * inv) as f32));
            }
            loudness.push(&self.scratch);
        } else {
            loudness.push(channels);
        }
    }

    /// What it measured so far.
    pub fn summary(&self) -> LevelSummary {
        let loudness = self.loudness.as_ref();
        LevelSummary {
            scale: self.scale,
            peak: self.peak.iter().copied().fold(0.0, f64::max),
            over: self.over,
            places: self.runs,
            first_places: self.places.clone(),
            integrated: loudness.and_then(Loudness::integrated),
            max_momentary: loudness.and_then(Loudness::max_momentary),
            max_short_term: loudness.and_then(Loudness::max_short_term),
            limits: self.limits.clone(),
        }
    }
}

/// A [`LevelMeter`]'s findings.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelSummary {
    pub scale: Scale,
    /// The sample peak over every channel, as a fraction of full scale.
    pub peak: f64,
    /// Sample instants at or over full scale, the runs of them, and when the first runs start.
    pub over: u64,
    pub places: u64,
    pub first_places: Vec<f64>,
    pub integrated: Option<f64>,
    pub max_momentary: Option<f64>,
    pub max_short_term: Option<f64>,
    pub limits: Vec<LimitLevel>,
}

impl LevelSummary {
    /// The peak in dB against full scale.
    pub fn peak_db(&self) -> f64 {
        db(self.peak)
    }

    pub fn verdict(&self) -> Verdict {
        if self.over > 0 {
            Verdict::Clips
        } else if self.limits.iter().any(|l| l.over > 0) {
            Verdict::OverLimit
        } else if self.integrated.is_some_and(|i| i > HOT_LUFS) || self.peak_db() > HOT_PEAK_DB {
            Verdict::Hot
        } else if self.integrated.is_some_and(|i| i < QUIET_LUFS) {
            Verdict::Quiet
        } else if self.peak == 0.0 {
            Verdict::Silent
        } else {
            Verdict::Fine
        }
    }

    /// One line: `peak -0.0 dBFS, 412 samples at full scale (3 places, first at 12.4 s),
    /// -14.2 LUFS integrated, max momentary -9.8 LUFS; 4.3 dB over the VHS linear MOL. Clips.`
    pub fn line(&self) -> String {
        let mut s = format!("peak {}", self.scale.label(self.peak_db()));
        if self.over > 0 {
            let at = if self.scale.analog.is_some() {
                "over"
            } else {
                "at"
            };
            s += &format!(
                ", {} sample{} {at} full scale ({} place{}, first at {:.1} s)",
                self.over,
                plural(self.over),
                self.places,
                plural(self.places),
                self.first_places.first().copied().unwrap_or(0.0)
            );
        }
        match self.integrated {
            Some(i) => s += &format!(", {i:.1} LUFS integrated"),
            None if self.peak > 0.0 => s += ", too quiet or short for integrated loudness",
            None => {}
        }
        if let Some(m) = self.max_momentary.filter(|m| m.is_finite()) {
            s += &format!(", max momentary {m:.1} LUFS");
        }
        for l in self.limits.iter().filter(|l| l.over > 0) {
            s += &format!("; {:.1} dB over the {}", db(self.peak / l.at), l.name);
        }
        format!("{s}. {}.", self.verdict())
    }
}

/// How much audio momentary loudness reads: 400 ms.
pub const MOMENTARY_SECONDS: f64 = 0.4;

/// What a preview meter shows for one frame of one stream.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub scale: Scale,
    /// Per channel, the frame's sample peak as a fraction of full scale.
    pub peak: Vec<f64>,
    /// Per channel, the peak over the history and the frame: the meter's peak hold.
    pub hold: Vec<f64>,
    /// Per channel, the frame's samples at or over full scale.
    pub over: Vec<u64>,
    /// The loudness of the 400 ms ending with the frame, once that much audio is there.
    pub momentary: Option<f64>,
    /// The limits watched, with the frame's samples over each.
    pub limits: Vec<LimitLevel>,
}

impl Reading {
    /// The reading of `frame`'s blocks, with `history` (the blocks just before, in order) for
    /// the peak hold and the momentary loudness.
    pub fn of(
        scale: Scale,
        history: &[&Signal],
        frame: &[&Signal],
        limits: &[AudioLimit],
    ) -> Reading {
        let mut limits: Vec<LimitLevel> = limits
            .iter()
            .map(|l| LimitLevel {
                name: l.name.clone(),
                at: scale.fraction(l.peak),
                over: 0,
            })
            .collect();
        let mut peak: Vec<f64> = Vec::new();
        let mut over: Vec<u64> = Vec::new();
        for level in frame.iter().filter_map(|s| BlockLevel::of(s, &scale)) {
            peak.resize(level.peak.len().max(peak.len()), 0.0);
            over.resize(peak.len(), 0);
            for (c, &p) in level.peak.iter().enumerate() {
                peak[c] = peak[c].max(p);
                over[c] += level.over[c];
            }
        }
        let inv = 1.0 / scale.full_scale;
        for (_, _, channels) in frame.iter().filter_map(|s| audio_channels(s)) {
            for i in 0..channels.first().map_or(0, Vec::len) {
                let most = channels
                    .iter()
                    .map(|c| f64::from(c[i]).abs() * inv)
                    .fold(0.0, f64::max);
                for limit in &mut limits {
                    limit.over += u64::from(most > limit.at);
                }
            }
        }
        let mut hold = peak.clone();
        for level in history.iter().filter_map(|s| BlockLevel::of(s, &scale)) {
            for (c, &p) in level.peak.iter().enumerate().take(hold.len()) {
                hold[c] = hold[c].max(p);
            }
        }
        Reading {
            scale,
            peak,
            hold,
            over,
            momentary: momentary(&scale, history.iter().chain(frame).copied()),
            limits,
        }
    }
}

/// The loudness of the last 400 ms of `blocks`, or `None` with less than that.
fn momentary<'a>(scale: &Scale, blocks: impl Iterator<Item = &'a Signal>) -> Option<f64> {
    let mut rate = 0;
    let mut joined: Vec<Vec<f32>> = Vec::new();
    let inv = 1.0 / scale.full_scale;
    for (r, _, channels) in blocks.filter_map(audio_channels) {
        if joined.is_empty() {
            rate = r;
            joined.resize_with(channels.len(), Vec::new);
        }
        if r != rate || channels.len() != joined.len() {
            return None;
        }
        for (j, c) in joined.iter_mut().zip(channels) {
            j.extend(c.iter().map(|&x| (f64::from(x) * inv) as f32));
        }
    }
    // Whole 100 ms steps that end with the last sample, so the reading ends with the frame.
    let step = (f64::from(rate) / 10.0).round() as usize;
    let len = joined.first().map_or(0, Vec::len);
    if rate == 0 || (len as f64) < f64::from(rate) * MOMENTARY_SECONDS - 0.5 {
        return None;
    }
    let skip = len % step;
    let mut loudness = Loudness::new(f64::from(rate), joined.len());
    let tail: Vec<&[f32]> = joined.iter().map(|c| &c[skip..]).collect();
    loudness.push(&tail);
    loudness.momentary()
}

fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{
        AnalogAudioFormat, AudioBlock, ChannelLayout, DigitalAudioFormat,
        audio::{dbfs_to_scale, dbu_to_volts},
    };

    fn clock() -> AudioClock {
        AudioClock::new(48_000, ChannelLayout::Mono, Rational::new(25, 1))
    }

    fn sine(amp: f64, k: u64) -> Vec<f32> {
        let first = clock().first_sample(k);
        (0..clock().block_len(k))
            .map(|n| {
                let t = (first + n as u64) as f64 / 48_000.0;
                (amp * (std::f64::consts::TAU * 997.0 * t).sin()) as f32
            })
            .collect()
    }

    fn digital(samples: Vec<f32>, k: u64) -> Signal {
        let f = DigitalAudioFormat::new(clock(), 16);
        Signal::DigitalAudio(AudioBlock::from_channels(f, k, vec![samples]).unwrap())
    }

    #[test]
    fn a_digital_sine_peaks_where_it_should() {
        let scale = Scale::of(&SignalFormat::DigitalAudio(DigitalAudioFormat::new(
            clock(),
            16,
        )))
        .unwrap();
        let mut m = LevelMeter::new(scale, &[]);
        for k in 0..50 {
            m.push(&digital(sine(dbfs_to_scale(-6.0), k), k));
        }
        let s = m.summary();
        assert!((s.peak_db() + 6.0).abs() < 0.01, "{}", s.peak_db());
        assert_eq!(s.over, 0);
        // A −6 dBFS sine near 1 kHz reads about −9 LUFS in mono.
        let i = s.integrated.unwrap();
        assert!((i + 9.0).abs() < 0.3, "{i}");
        assert_eq!(s.verdict(), Verdict::Hot);
    }

    #[test]
    fn a_clipped_block_counts_its_samples_and_places() {
        let scale = Scale::of(&SignalFormat::DigitalAudio(DigitalAudioFormat::new(
            clock(),
            16,
        )))
        .unwrap();
        let clipped: Vec<f32> = sine(2.0, 0)
            .into_iter()
            .map(|x| x.clamp(-1.0, 1.0))
            .collect();
        let block = digital(clipped.clone(), 0);
        let level = BlockLevel::of(&block, &scale).unwrap();
        let expected = clipped.iter().filter(|x| x.abs() >= 1.0).count() as u64;
        assert!(expected > 0);
        assert_eq!(level.over[0], expected);
        let mut m = LevelMeter::new(scale, &[]);
        m.push(&block);
        let s = m.summary();
        assert_eq!(s.over, expected);
        // Two clipped half-cycles per cycle of 997 Hz over 40 ms.
        assert!((78..=81).contains(&s.places), "{}", s.places);
        assert_eq!(s.verdict(), Verdict::Clips);
        assert!(s.line().contains("samples at full scale"), "{}", s.line());
    }

    #[test]
    fn analog_reads_against_the_alignment() {
        let volts = dbu_to_volts(18.0) * std::f64::consts::SQRT_2;
        for (alignment, expected) in [(Alignment::EbuR68, 0.0), (Alignment::SmpteRp155, -6.0)] {
            let f = AnalogAudioFormat::new(clock()).with_alignment(Some(alignment));
            let scale = Scale::of(&SignalFormat::AnalogAudio(f)).unwrap();
            let block = AudioBlock::from_channels(f, 0, vec![sine(volts, 0)]).unwrap();
            let level = BlockLevel::of(&Signal::AnalogAudio(block), &scale).unwrap();
            let d = db(level.peak[0]);
            assert!((d - expected).abs() < 0.01, "{alignment}: {d}");
            assert_eq!(scale.label(d), format!("{:+.1} dBu", 18.0), "{alignment}");
        }
    }

    #[test]
    fn a_limit_counts_what_passes_it() {
        let f = AnalogAudioFormat::new(clock());
        let scale = Scale::of(&SignalFormat::AnalogAudio(f)).unwrap();
        let mol = AudioLimit {
            port: PortRef::Output(1),
            peak: dbu_to_volts(6.0) * std::f64::consts::SQRT_2,
            name: "VHS linear MOL".into(),
        };
        let mut m = LevelMeter::new(scale, &[mol]);
        let volts = dbu_to_volts(10.0) * std::f64::consts::SQRT_2;
        let block = AudioBlock::from_channels(f, 0, vec![sine(volts, 0)]).unwrap();
        m.push(&Signal::AnalogAudio(block));
        let s = m.summary();
        assert_eq!(s.over, 0);
        assert!(s.limits[0].over > 0);
        assert_eq!(s.verdict(), Verdict::OverLimit);
        assert!(
            s.line().contains("4.0 dB over the VHS linear MOL"),
            "{}",
            s.line()
        );
    }

    #[test]
    fn a_reading_holds_peaks_and_needs_400_ms_for_loudness() {
        let scale = Scale::of(&SignalFormat::DigitalAudio(DigitalAudioFormat::new(
            clock(),
            16,
        )))
        .unwrap();
        let history: Vec<Signal> = (0..10)
            .map(|k| digital(sine(dbfs_to_scale(if k == 0 { -3.0 } else { -6.0 }), k), k))
            .collect();
        let frame = digital(sine(dbfs_to_scale(-6.0), 10), 10);
        let all: Vec<&Signal> = history.iter().collect();
        let r = Reading::of(scale, &all, &[&frame], &[]);
        assert!((db(r.peak[0]) + 6.0).abs() < 0.01, "{:?}", r.peak);
        assert!((db(r.hold[0]) + 3.0).abs() < 0.01, "{:?}", r.hold);
        assert_eq!(r.over, [0]);
        let m = r.momentary.unwrap();
        assert!((m + 9.0).abs() < 0.3, "{m}");
        // 200 ms isn't enough.
        let r = Reading::of(scale, &all[5..], &[&frame], &[]);
        assert_eq!(r.momentary, None);
    }
}
