//! One track's streaming state, and the parts of the chain the tracks share.

use mrvs_dsp::compander::{Compander, CompanderState};
use mrvs_dsp::eq::TapeEq;
use mrvs_dsp::iir::{Cascade, CascadeState};
use mrvs_dsp::noise::Hiss;
use mrvs_dsp::tape::{SpacingLoss, SpacingLossState};
use mrvs_dsp::transport::{Transport, WowFlutter};
use mrvs_dsp::{Fir, FirStream};

/// What every track of a deck shares: the filters' designs and the noise's shape.
pub(super) struct Shared {
    pub fs: f64,
    pub record: TapeEq,
    pub playback: TapeEq,
    /// The head's losses (gap, spacing, azimuth) on the signal.
    pub loss: Fir,
    /// The electronics' band.
    pub band: Cascade,
    /// The hiss: its r.m.s. and its spectrum (`(Hz, dB)`, the head's losses but the azimuth's).
    pub hiss_sigma: f32,
    pub hiss_spectrum: Vec<(f64, f64)>,
    pub transport: Transport,
    /// The head's lift off the tape, if the tape has flaws or edge damage.
    pub spacing: Option<SpacingLoss>,
}

/// The noise reduction's compander and the scale from volts to its units.
pub(super) struct Nr {
    pub compander: Compander,
    pub scale: f32,
}

/// One track's state across blocks.
pub(super) struct Channel {
    pub encode: Option<CompanderState>,
    pub decode: Option<CompanderState>,
    pub record: CascadeState,
    pub loss: FirStream,
    pub wow: WowFlutter,
    pub hiss: Hiss,
    pub spacing: Option<SpacingLossState>,
    pub playback: CascadeState,
    pub band: CascadeState,
}

impl Channel {
    /// A track starting at sample `first`.
    pub fn new(shared: &Shared, nr: Option<&Nr>, first: u64) -> Channel {
        Channel {
            encode: nr.map(|n| n.compander.state()),
            decode: nr.map(|n| n.compander.state()),
            record: shared.record.cascade().state(),
            loss: FirStream::new(&shared.loss),
            wow: WowFlutter::new(shared.fs, shared.transport.clone()).starting_at(first),
            hiss: Hiss::new(shared.fs, shared.hiss_sigma, &shared.hiss_spectrum),
            spacing: shared.spacing.as_ref().map(SpacingLoss::state),
            playback: shared.playback.cascade().state(),
            band: shared.band.state(),
        }
    }
}

/// Runs `f` over `buf` as input and output, through `tmp`.
pub(super) fn in_place(buf: &mut [f32], tmp: &mut Vec<f32>, f: impl FnOnce(&[f32], &mut [f32])) {
    tmp.clear();
    tmp.extend_from_slice(buf);
    f(tmp, buf);
}
