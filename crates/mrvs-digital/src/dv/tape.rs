//! The tape: errors along the helical tracks, the deck's C2 error correction, and head clogs.
//!
//! Each DIF sequence is one track (a frame of several channels has the channels' sequences one
//! after another), recorded by the heads in turn: A (even tracks) and B (odd) on the 25 Mbit/s
//! formats, four heads on DVCPRO50 and DVCPRO HD ([`DvProfile::heads`]). A
//! track's video sector is 149 sync blocks (IEC 61834-2): two VAUX, the 135 video blocks in
//! DIF order, one more VAUX and 11 of C2 (outer Reed-Solomon) parity.
//! - **Errors** come in bursts of consecutive sync blocks: a Poisson number per frame, each on
//!   a random track at a random place, its length log-normal around a median.
//! - **C2 correction** fills up to 11 erased sync blocks per sector, so short bursts vanish
//!   and a track that takes more loses every flagged block: DV's cliff, perfect until it
//!   breaks up.
//! - **A clogged head** reads nothing: every other track is lost (every fourth with four heads). A chain over frames (a clog
//!   lasts half a second on average); some clogs take both heads, and the frame is lost.
//!
//! Errors are drawn per frame (seeded by the frame's index), so a slice of a render has that
//! part of the whole render's errors; the clog is a chain, started afresh when frames stop
//! being consecutive.
//!
//! HDV's tape ([`crate::hdv::tape`]) draws its errors and clogs the same way ([`draw_bursts`],
//! [`Clogs`]).

use mrvs_core::module::{Rng, Seeder};
use mrvs_dsp::noise::{gaussian_pair, uniform};

use crate::dv::dif::{SEGMENT_MBS, SEGMENTS, VIDEO_BLOCKS};
use crate::formats::dv25::DvProfile;

/// Seeder streams ("DE", "DC").
pub(crate) const ERROR_STREAM: u32 = 0x4445;
pub(crate) const CLOG_STREAM: u32 = 0x4443;

/// Sync blocks in a track's video sector, and where its video blocks start.
pub const SECTOR_BLOCKS: usize = 149;
/// Where a sector's video sync blocks start.
pub const FIRST_VIDEO: usize = 2;
/// The erasures C2 can fill in one sector.
pub const C2_ERASURES: usize = 11;
/// The spread of burst lengths (σ of the log).
const BURST_SPREAD: f64 = 0.9;
/// How long a clog lasts on average, s.
const CLOG_EPISODE_S: f64 = 0.5;

/// The tape's condition. The default is a perfect tape: nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TapeSpec {
    /// Error bursts per second.
    pub errors_per_s: f64,
    /// The median burst, in sync blocks.
    pub burst_blocks: f64,
    /// The share of the time a head is clogged.
    pub clog: f64,
    /// The share of clogs that take both heads.
    pub clog_both: f64,
    /// The deck's C2 error correction.
    pub ecc: bool,
}

impl Default for TapeSpec {
    fn default() -> Self {
        TapeSpec {
            errors_per_s: 0.0,
            burst_blocks: 6.0,
            clog: 0.0,
            clog_both: 0.2,
            ecc: true,
        }
    }
}

/// Which heads are clogged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Clog {
    #[default]
    None,
    /// One head: head `h` of `n` records tracks `h`, `h + n`, … (with two, A takes the even
    /// tracks and B the odd).
    Head(u8),
    Both,
}

impl Clog {
    /// Whether the clog loses track `track` of a deck with `heads` heads.
    pub fn loses(self, track: usize, heads: usize) -> bool {
        match self {
            Clog::None => false,
            Clog::Head(h) => track % heads == usize::from(h),
            Clog::Both => true,
        }
    }
}

/// The video blocks of one DIF frame that didn't play back.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Damage {
    sequences: usize,
    bad: Vec<bool>,
    pub clog: Clog,
}

impl Damage {
    /// No damage.
    pub fn none(profile: impl Into<DvProfile>) -> Damage {
        let tracks = profile.into().tracks();
        Damage {
            sequences: tracks,
            bad: vec![false; tracks * VIDEO_BLOCKS],
            clog: Clog::None,
        }
    }

    /// Marks video block `block` (0–134, DIF order) of sequence (track) `sequence` bad.
    pub fn mark(&mut self, sequence: usize, block: usize) {
        self.bad[sequence * VIDEO_BLOCKS + block] = true;
    }

    pub fn is_bad(&self, sequence: usize, block: usize) -> bool {
        self.bad[sequence * VIDEO_BLOCKS + block]
    }

    /// Whether any block of video segment `segment` of `sequence` is bad.
    pub fn segment_bad(&self, sequence: usize, segment: usize) -> bool {
        let start = sequence * VIDEO_BLOCKS + segment * SEGMENT_MBS;
        self.bad[start..start + SEGMENT_MBS].iter().any(|&b| b)
    }

    /// Bad video segments.
    pub fn bad_segments(&self) -> usize {
        (0..self.sequences)
            .flat_map(|q| (0..SEGMENTS).map(move |s| (q, s)))
            .filter(|&(q, s)| self.segment_bad(q, s))
            .count()
    }

    /// Whether every video segment is bad.
    pub fn is_total(&self) -> bool {
        self.bad_segments() == self.sequences * SEGMENTS
    }

    pub fn is_clean(&self) -> bool {
        !self.bad.iter().any(|&b| b)
    }

    /// The bad blocks, one bit each, for checksums.
    pub fn bits(&self) -> &[bool] {
        &self.bad
    }
}

/// The tape and the deck's heads.
#[derive(Debug, Clone)]
pub struct Tape {
    spec: TapeSpec,
    profile: DvProfile,
    fps: f64,
    clogs: Clogs,
}

impl Tape {
    pub fn new(profile: impl Into<DvProfile>, spec: TapeSpec) -> Tape {
        let profile = profile.into();
        Tape {
            spec,
            profile,
            fps: profile.frame_rate().to_f64(),
            clogs: Clogs::new(&spec, profile.heads(), profile.frame_rate().to_f64()),
        }
    }

    /// What frame `frame` loses.
    pub fn damage(&mut self, frame: u64, seeder: &Seeder) -> Damage {
        let clog = self.clogs.at(frame, seeder);
        let tracks = self.profile.tracks();
        let mut erased = vec![[false; SECTOR_BLOCKS]; tracks];
        for b in draw_bursts(&self.spec, frame, tracks, self.fps, SECTOR_BLOCKS, seeder) {
            erased[b.track][b.start..(b.start + b.length).min(SECTOR_BLOCKS)].fill(true);
        }
        self.read(&erased, clog)
    }

    /// What the deck reads from tracks with these sync blocks erased (one sector per track, in
    /// recording order: two VAUX, 135 video, one VAUX, 11 C2 parity) and these
    /// heads clogged, after C2 correction.
    pub fn read(&self, erased: &[[bool; SECTOR_BLOCKS]], clog: Clog) -> Damage {
        let mut damage = Damage::none(self.profile);
        damage.clog = clog;
        let heads = self.profile.heads();
        for (track, sector) in erased.iter().enumerate() {
            if clog.loses(track, heads) {
                (0..VIDEO_BLOCKS).for_each(|b| damage.mark(track, b));
                continue;
            }
            let count = sector.iter().filter(|&&e| e).count();
            if count == 0 || (self.spec.ecc && count <= C2_ERASURES) {
                continue;
            }
            for b in 0..VIDEO_BLOCKS {
                if sector[FIRST_VIDEO + b] {
                    damage.mark(track, b);
                }
            }
        }
        damage
    }
}

/// One error burst: `length` sync blocks from block `start` (of [`SECTOR_BLOCKS`]) of track
/// `track` (of a frame's), in recording order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Burst {
    pub track: usize,
    pub start: usize,
    pub length: usize,
}

/// The error bursts of frame `frame` (seeded by its index) on a tape in condition `spec`
/// running at `fps` frames a second, `tracks` tracks a frame; a burst is at most `longest`
/// sync blocks (a recorder whose bursts can run on into the next tracks allows more than one
/// sector).
pub fn draw_bursts(
    spec: &TapeSpec,
    frame: u64,
    tracks: usize,
    fps: f64,
    longest: usize,
    seeder: &Seeder,
) -> Vec<Burst> {
    let mut out = Vec::new();
    if spec.errors_per_s <= 0.0 || spec.burst_blocks <= 0.0 {
        return out;
    }
    let mut rng = seeder.stream(ERROR_STREAM).field_rng(frame);
    for _ in 0..poisson(&mut rng, spec.errors_per_s / fps) {
        let track = ((f64::from(uniform(&mut rng)) * tracks as f64) as usize).min(tracks - 1);
        let start =
            ((f64::from(uniform(&mut rng)) * SECTOR_BLOCKS as f64) as usize).min(SECTOR_BLOCKS - 1);
        let g = f64::from(gaussian_pair(&mut rng).0);
        let length = (spec.burst_blocks * libm::exp(BURST_SPREAD * g))
            .round()
            .clamp(1.0, longest as f64) as usize;
        out.push(Burst {
            track,
            start,
            length,
        });
    }
    out
}

/// The heads' clogs, frame by frame: a chain over frames (a clog lasts
/// half a second on average), started afresh in its steady state when frames stop being
/// consecutive. Each frame's step is seeded by its index.
#[derive(Debug, Clone)]
pub struct Clogs {
    /// The share of the time a head is clogged, and of clogs that take both heads.
    share: f64,
    both: f64,
    heads: usize,
    fps: f64,
    /// The last frame's index and clog state.
    last: Option<(u64, Clog)>,
}

impl Clogs {
    pub fn new(spec: &TapeSpec, heads: usize, fps: f64) -> Clogs {
        Clogs {
            share: spec.clog,
            both: spec.clog_both,
            heads,
            fps,
            last: None,
        }
    }

    /// Which heads are clogged in frame `frame`.
    pub fn at(&mut self, frame: u64, seeder: &Seeder) -> Clog {
        let share = self.share.clamp(0.0, 0.99);
        if share <= 0.0 {
            return Clog::None;
        }
        let mut rng = seeder.stream(CLOG_STREAM).field_rng(frame);
        let p_off = (1.0 / (CLOG_EPISODE_S * self.fps)).min(1.0);
        let p_on = (p_off * share / (1.0 - share)).min(1.0);
        let on = match self.last {
            Some((f, state)) if f == frame => return state,
            Some((f, state)) if f + 1 == frame => {
                let u = f64::from(uniform(&mut rng));
                if state == Clog::None {
                    u < p_on
                } else if u >= p_off {
                    // The clog goes on: the same heads.
                    self.last = Some((frame, state));
                    return state;
                } else {
                    false
                }
            }
            // Start in the chain's steady state.
            _ => f64::from(uniform(&mut rng)) < share,
        };
        let state = if on {
            let u = f64::from(uniform(&mut rng));
            if u < self.both {
                Clog::Both
            } else {
                // With two heads, exactly `uniform >= 0.5`.
                let h = (f64::from(uniform(&mut rng)) * self.heads as f64) as usize;
                Clog::Head(h.min(self.heads - 1) as u8)
            }
        } else {
            Clog::None
        };
        self.last = Some((frame, state));
        state
    }
}

/// A Poisson sample (Knuth's method; the means here are small).
fn poisson(rng: &mut Rng, mean: f64) -> usize {
    if mean <= 0.0 {
        return 0;
    }
    if mean > 200.0 {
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
    use super::*;
    use crate::formats::dv25::DvSystem;
    use mrvs_core::graph::NodeId;

    #[test]
    fn a_perfect_tape_loses_nothing() {
        let mut tape = Tape::new(DvSystem::Sys525, TapeSpec::default());
        let seeder = Seeder::new(1, NodeId(1));
        assert!((0..100).all(|f| tape.damage(f, &seeder).is_clean()));
    }

    #[test]
    fn clogs_last_and_take_the_set_share() {
        let spec = TapeSpec {
            clog: 0.3,
            clog_both: 0.0,
            ..TapeSpec::default()
        };
        let mut tape = Tape::new(DvSystem::Sys625, spec);
        let seeder = Seeder::new(7, NodeId(2));
        let states: Vec<Clog> = (0..5000).map(|f| tape.damage(f, &seeder).clog).collect();
        let clogged = states.iter().filter(|&&c| c != Clog::None).count() as f64 / 5000.0;
        assert!((clogged - 0.3).abs() < 0.08, "{clogged}");
        let episodes = states
            .windows(2)
            .filter(|w| w[0] == Clog::None && w[1] != Clog::None)
            .count();
        let mean_frames = clogged * 5000.0 / episodes as f64;
        assert!((8.0..20.0).contains(&mean_frames), "{mean_frames}");
        assert!(!states.contains(&Clog::Both));
    }
}
