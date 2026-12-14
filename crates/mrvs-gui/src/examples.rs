//! The example pipelines (`examples/`), built in so File → Examples works from any directory.

/// One example pipeline.
#[derive(Debug, Clone, Copy)]
pub struct Example {
    /// Its file name in `examples/`.
    pub file: &'static str,
    pub title: &'static str,
    pub json: &'static str,
}

/// Every example, by file name.
pub const EXAMPLES: &[Example] = &[
    Example {
        file: "archive-prores.json",
        title: "Archive: ProRes 422 HQ in MOV",
        json: include_str!("../../../examples/archive-prores.json"),
    },
    Example {
        file: "bars-tone-ground-loop-x264.json",
        title: "EBU bars and tone through a ground loop (no input)",
        json: include_str!("../../../examples/bars-tone-ground-loop-x264.json"),
    },
    Example {
        file: "bars-tone-x264.json",
        title: "EBU bars and tone, 576i (no input)",
        json: include_str!("../../../examples/bars-tone-x264.json"),
    },
    Example {
        file: "bars-x264.json",
        title: "SMPTE bars, 1080i50 (no input)",
        json: include_str!("../../../examples/bars-x264.json"),
    },
    Example {
        file: "betamax-beta2-x264.json",
        title: "Betamax Beta II, NTSC composite",
        json: include_str!("../../../examples/betamax-beta2-x264.json"),
    },
    Example {
        file: "bw-composite-x264.json",
        title: "B/W composite, 480i",
        json: include_str!("../../../examples/bw-composite-x264.json"),
    },
    Example {
        file: "dvd-scratched-x264.json",
        title: "DVD from a scratched disc",
        json: include_str!("../../../examples/dvd-scratched-x264.json"),
    },
    Example {
        file: "dvd-sp-vob.json",
        title: "DVD recorder at SP, with the VOB",
        json: include_str!("../../../examples/dvd-sp-vob.json"),
    },
    Example {
        file: "ed-beta-beta2-x264.json",
        title: "ED Beta at Beta II, NTSC S-Video",
        json: include_str!("../../../examples/ed-beta-beta2-x264.json"),
    },
    Example {
        file: "hdv-dropout-x264.json",
        title: "HDV from a worn tape",
        json: include_str!("../../../examples/hdv-dropout-x264.json"),
    },
    Example {
        file: "hi8-sp-x264.json",
        title: "Hi8 SP, PAL S-Video",
        json: include_str!("../../../examples/hi8-sp-x264.json"),
    },
    Example {
        file: "home-video-vhs-x264.json",
        title: "Home video: VHS SP copy of a camcorder tape",
        json: include_str!("../../../examples/home-video-vhs-x264.json"),
    },
    Example {
        file: "lossless-x264.json",
        title: "Lossless H.264 in MKV",
        json: include_str!("../../../examples/lossless-x264.json"),
    },
    Example {
        file: "minidv-worn-x264.json",
        title: "miniDV from a worn tape",
        json: include_str!("../../../examples/minidv-worn-x264.json"),
    },
    Example {
        file: "ntsc-480i-x264.json",
        title: "Converted to 480i NTSC",
        json: include_str!("../../../examples/ntsc-480i-x264.json"),
    },
    Example {
        file: "pal-speedup-x264.json",
        title: "PAL speed-up: film at 25 frames/s, audio conformed",
        json: include_str!("../../../examples/pal-speedup-x264.json"),
    },
    Example {
        file: "pal-to-ntsc-analog-x264.json",
        title: "PAL to NTSC, analog field-store converter (no input)",
        json: include_str!("../../../examples/pal-to-ntsc-analog-x264.json"),
    },
    Example {
        file: "pal-to-ntsc-x264.json",
        title: "PAL to NTSC, field-blend converter (no input)",
        json: include_str!("../../../examples/pal-to-ntsc-x264.json"),
    },
    Example {
        file: "pal60-on-ntsc443-set-x264.json",
        title: "PAL-60 bars on an NTSC-4.43 set (no input)",
        json: include_str!("../../../examples/pal60-on-ntsc443-set-x264.json"),
    },
    Example {
        file: "svhs-sp-x264.json",
        title: "S-VHS SP, PAL S-Video",
        json: include_str!("../../../examples/svhs-sp-x264.json"),
    },
    Example {
        file: "umatic-dub-x264.json",
        title: "U-matic Low Band dubbed over Y/688, PAL composite",
        json: include_str!("../../../examples/umatic-dub-x264.json"),
    },
    Example {
        file: "vcd-mpg.json",
        title: "Video CD, with the disc's MPG",
        json: include_str!("../../../examples/vcd-mpg.json"),
    },
    Example {
        file: "vhs-ep-worn-x264.json",
        title: "VHS EP, worn tape, 2nd generation",
        json: include_str!("../../../examples/vhs-ep-worn-x264.json"),
    },
    Example {
        file: "vhs-mesecam-x264.json",
        title: "VHS SP as MESECAM",
        json: include_str!("../../../examples/vhs-mesecam-x264.json"),
    },
    Example {
        file: "vhs-sp-x264.json",
        title: "VHS SP, PAL composite",
        json: include_str!("../../../examples/vhs-sp-x264.json"),
    },
    Example {
        file: "video8-sp-x264.json",
        title: "Video8 SP, PAL composite",
        json: include_str!("../../../examples/video8-sp-x264.json"),
    },
    Example {
        file: "web-x264.json",
        title: "Web: H.264 High in MP4",
        json: include_str!("../../../examples/web-x264.json"),
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    #[test]
    fn every_example_is_listed_and_opens() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
        let on_disk = std::fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "json")
            })
            .count();
        assert_eq!(EXAMPLES.len(), on_disk, "list every example in examples.rs");
        let registry = mrvs_frontend::registry();
        for example in EXAMPLES {
            let (doc, warnings) = Document::parse(example.json, &registry, None, false)
                .unwrap_or_else(|e| panic!("{}: {e}", example.file));
            assert!(warnings.is_empty());
            assert!(doc.graph().check(&registry).is_ok(), "{}", example.file);
        }
    }
}
