//! Video standards: line standards and sample clocks ([`line`](mod@line)), colour systems ([`color`]) and
//! signal levels ([`levels`]).

pub mod color;
pub mod levels;
pub mod line;

pub use color::{BurstPhase, BurstSpec, ColorSystem, Subcarrier};
pub use levels::Levels;
pub use line::{
    AnalogLineTiming, BaseClock, DigitalLineTiming, HdRate, HdScan, LineStandard, SampleRate,
    VerticalTiming,
};
