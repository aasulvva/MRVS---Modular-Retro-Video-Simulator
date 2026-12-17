//! RF: a composite signal on a vision carrier, as a transmitter or an RF modulator sent it and a
//! TV's tuner received it, simulated as the **complex envelope** at baseband (ARCHITECTURE §3).
//!
//! An RF field has the composite signal's format with `form: Rf` and two channels, I and Q: the
//! envelope in volts, as the r.m.s. carrier voltage at a 75 Ω receiver input, with the vision
//! carrier at 0 Hz and the main (upper) sideband at positive frequencies. 60 dBµV of peak
//! envelope (the sync tip under negative modulation) is |I + jQ| = 1 mV. The sample rate and
//! line-locked grid are the composite signal's, and `levels` keep the composite levels the
//! envelope was made from.
//!
//! - [`Modulator`]: composite or S-Video to RF. The levels are mapped to carrier amplitude
//!   (negative or positive modulation, at BT.1701's depths), the double-sideband envelope is
//!   cut to a vestigial sideband, and the sound carrier is added. A cheap modulator's video stage
//!   (chroma delay and level, over-modulation) and sound buzz are settings.
//! - [`Channel`]: on the way: ghosts (multipath), another station on the same or a neighbouring
//!   channel, impulse noise, and a level change.
//! - [`Receiver`]: RF to composite. Receiver noise (from the noise figure), the tuner's overload,
//!   the IF filter's Nyquist slope, sound trap and selectivity (shifted by the fine tuning), a
//!   synchronous or envelope detector, and AGC.
//! - [`RfSystem`]: the systems' channel, sidebands, sound carrier and levels.

mod channel;
mod modulator;
mod nicam;
mod receiver;
pub mod sound;
mod system;

pub use channel::{
    Channel, ChannelSpec, Echo, ImpulseSource, Impulses, Interference, InterfererKind, MAX_ECHOES,
};
pub use modulator::{Modulator, ModulatorSpec};
pub use nicam::NicamStatus;
pub use receiver::{Detector, Receiver, ReceiverSpec};
pub use sound::{
    DualOutput, Multiplex, Received, SoundDetector, SoundModulator, SoundReceiver, SoundSpec,
    StereoDecoder,
};
pub use system::{RfParams, RfSystem};

use mrvs_core::CoreError;
use mrvs_core::signal::AnalogFormat;
use mrvs_core::standards::Levels;

/// The voltage of `dbuv` (0 dBµV is 1 µV).
pub fn dbuv_to_volts(dbuv: f64) -> f64 {
    1.0e-6 * libm::pow(10.0, dbuv / 20.0)
}

/// The length of the RF filters: 40 µs of taps, which resolves their 0.25 MHz edges and the
/// sound trap.
fn filter_len(fs: f64) -> usize {
    (libm::round(fs * 40.0e-6) as usize) | 1
}

/// The system for `format` (an encoded signal), `system` or the colour system's usual one,
/// checked against the lines.
fn system_for(format: &AnalogFormat, system: Option<RfSystem>) -> Result<RfSystem, CoreError> {
    let colour = format
        .color_system
        .ok_or_else(|| CoreError::Incompatible("RF carries an encoded signal".into()))?;
    let system = system.unwrap_or_else(|| RfSystem::auto(colour));
    system.check(format.line_standard)?;
    Ok(system)
}

/// The modulation law: composite volts to carrier amplitude (a fraction of the peak envelope),
/// a straight line from the sync tip to blanking and another from blanking to peak white,
/// through the system's levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LevelMap {
    sync_v: f64,
    white_v: f64,
    sync: f64,
    blanking: f64,
    white: f64,
}

impl LevelMap {
    pub(crate) fn new(levels: &Levels, rf: &RfParams) -> Self {
        LevelMap {
            sync_v: levels.sync_tip_v,
            white_v: levels.white_v,
            sync: rf.sync,
            blanking: rf.blanking,
            white: rf.peak_white,
        }
    }

    /// The carrier amplitude for `volts` (not clipped).
    pub(crate) fn envelope(&self, volts: f64) -> f64 {
        if volts < 0.0 {
            self.blanking + (self.sync - self.blanking) * volts / self.sync_v
        } else {
            self.blanking + (self.white - self.blanking) * volts / self.white_v
        }
    }

    /// The composite volts for carrier amplitude `a` (as a fraction of the nominal peak), from
    /// a signal that reached only `scale` of its nominal level: `scale · v(a / scale)`, where
    /// `v` inverts [`envelope`](Self::envelope). The whole video (sync, picture, burst) shrinks
    /// towards blanking, as a set's clamped video stage shows a signal its AGC could not bring
    /// up. At 1 it is the inverse itself; it stays finite down to 0.
    pub(crate) fn volts_at(&self, a: f64, scale: f64) -> f64 {
        let x = a - self.blanking * scale;
        let below = x / (self.sync - self.blanking) * self.sync_v;
        if below <= 0.0 {
            below
        } else {
            x / (self.white - self.blanking) * self.white_v
        }
    }

    pub(crate) fn sync(&self) -> f64 {
        self.sync
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::standards::ColorSystem;

    #[test]
    fn level_maps_invert() {
        for (colour, rf) in [
            (ColorSystem::NtscM, RfSystem::M),
            (ColorSystem::Pal, RfSystem::I),
            (ColorSystem::Secam, RfSystem::L),
        ] {
            let levels = Levels::for_system(colour);
            let map = LevelMap::new(&levels, &rf.params());
            for v in [-0.3, -0.1, 0.0, 0.2, 0.7, 0.9] {
                assert!(
                    (map.volts_at(map.envelope(v), 1.0) - v).abs() < 1e-12,
                    "{rf:?} {v}"
                );
                // A signal 10 dB short: the same video, a third as large, around blanking.
                let s = libm::pow(10.0, -0.5);
                let weak = map.volts_at(map.envelope(v) * s, s);
                assert!((weak - v * s).abs() < 1e-12, "{rf:?} {v}: {weak}");
            }
            assert!((map.envelope(levels.sync_tip_v) - rf.params().sync).abs() < 1e-12);
        }
        // M is one straight line: blanking at 75% puts 100 IRE at 12.5%.
        let map = LevelMap::new(
            &Levels::for_system(ColorSystem::NtscM),
            &RfSystem::M.params(),
        );
        assert!((map.envelope(100.0 / 140.0) - 0.125).abs() < 1e-12);
        assert!((dbuv_to_volts(60.0) - 1.0e-3).abs() < 1e-15);
    }
}
