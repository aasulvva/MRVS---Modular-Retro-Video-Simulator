//! `utility.tbc` in a pipeline (#17): the module against the engine, its presets, pass-through
//! and its refusal of RF.

use mrvs_core::module::ParamValue;
use mrvs_core::signal::AnalogFormat;
use mrvs_core::standards::ColorSystem;
use mrvs_measure::harness::{Source, Stage, capture};
use mrvs_measure::test_registry;
use mrvs_video::generate::render_field;
use mrvs_video::pattern::Pattern;
use mrvs_video::tbc::{Tbc, TbcSpec};

const TBC: &str = "utility.tbc";

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn bars() -> Vec<(&'static str, ParamValue)> {
    vec![("pattern", e("smpte_bars"))]
}

/// The module is the engine, with its defaults and with the frame synchroniser preset.
#[test]
fn module_is_the_engine() {
    let r = test_registry();
    let composite = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let picture = render_field(&Pattern::SmpteBars, &composite, 0).unwrap();
    for (preset, spec) in [
        (None, TbcSpec::default()),
        (
            Some("frame_sync"),
            TbcSpec {
                window_lines: Some(16.0),
                frame_store: true,
                bits: Some(10),
                ..TbcSpec::default()
            },
        ),
    ] {
        let stage = Stage {
            module: TBC,
            preset,
            params: &[],
        };
        let got = capture(&r, Source::NTSC, &bars(), Some(&stage));
        let want = Tbc::new(composite, &spec).unwrap().process(&picture);
        assert_eq!(got.fields()[0], &want, "{preset:?}");
    }
}

/// Mode none passes the input on.
#[test]
fn mode_none_passes_through() {
    let r = test_registry();
    let params = [("mode", e("none"))];
    let stage = Stage {
        module: TBC,
        preset: None,
        params: &params,
    };
    let got = capture(&r, Source::PAL, &bars(), Some(&stage));
    let source = capture(&r, Source::PAL, &bars(), None);
    assert_eq!(got.fields()[0], source.fields()[0]);
}
