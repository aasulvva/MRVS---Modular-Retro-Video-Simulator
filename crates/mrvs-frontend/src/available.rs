//! Options this build can't use, so a front end can grey them out with the reason (SPEC §2.5):
//! today, the video codecs the linked FFmpeg lacks (`ffmpeg-free` has no x264 or x265).

use std::sync::OnceLock;

use mrvs_io::VideoCodec;
use mrvs_io::modules::output;

/// Why option `option` of parameter `param` on module type `type_id` can't be used here, or
/// `None` when it can. Asking FFmpeg is done once per codec.
pub fn option_unavailable(type_id: &str, param: &str, option: &str) -> Option<String> {
    if type_id != output::TYPE_ID || param != "codec" {
        return None;
    }
    let codec = output::codec_for(option)?;
    codec_unavailable(codec)
}

fn codec_unavailable(codec: VideoCodec) -> Option<String> {
    static CODECS: OnceLock<Vec<(VideoCodec, Option<String>)>> = OnceLock::new();
    CODECS
        .get_or_init(|| {
            [VideoCodec::X264, VideoCodec::X265, VideoCodec::ProRes]
                .into_iter()
                .map(|c| (c, c.available().err().map(|e| e.to_string())))
                .collect()
        })
        .iter()
        .find(|(c, _)| *c == codec)
        .and_then(|(_, why)| why.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_codec_options_are_checked() {
        assert_eq!(option_unavailable(output::TYPE_ID, "profile", "x264"), None);
        assert_eq!(option_unavailable("tape.vhs", "codec", "x264"), None);
        assert_eq!(
            option_unavailable(output::TYPE_ID, "codec", "nonsense"),
            None
        );
    }

    #[test]
    fn agrees_with_ffmpeg() {
        for (option, codec) in [
            ("x264", VideoCodec::X264),
            ("x265", VideoCodec::X265),
            ("prores", VideoCodec::ProRes),
        ] {
            let why = option_unavailable(output::TYPE_ID, "codec", option);
            assert_eq!(why.is_none(), codec.available().is_ok(), "{option}");
        }
    }
}
