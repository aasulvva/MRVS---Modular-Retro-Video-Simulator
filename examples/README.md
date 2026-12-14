# Example pipelines

Pipelines as the GUI saves them, with empty file paths so `-i` and `-o` fill them in. Most are a
Digital Video Source feeding a Video File Output and differ in its codec settings; `bars-x264.json`
and the two `bars-tone-*.json` render a Test Pattern instead and need no input, `dvd-sp-vob.json` and
`vcd-mpg.json` have two outputs, and `pal-speedup-x264.json` and the `bars-tone-*.json` take
their audio through the graph.

| File | Output | Input it needs |
|---|---|---|
| `archive-prores.json` | ProRes 422 HQ (4:2:2 10-bit) in MOV | anything (other subsamplings are converted) |
| `bars-tone-x264.json` | 2 s of EBU bars, 576i, with the EBU stereo ident (1 kHz at −18 dBFS, the left channel cut for 250 ms every 3 s) from the pattern's audio output, lossless H.264 and PCM in MKV | none |
| `bars-tone-ground-loop-x264.json` | The same bars and tone, the tone through an Audio DAC, an Audio Line with a ground loop between two consumer machines (a 50 Hz buzz 50 dB below line-up) and a 24-bit Audio ADC | none |
| `bars-x264.json` | 2 s of SMPTE bars, 1080i50, lossless H.264 in MKV | none |
| `bw-composite-x264.json` | The source as 480i B/W (orthochromatic: reds go dark) on a burst-less B/W composite signal, digitised by the ADC, lossless H.264 in MKV | anything |
| `dvd-scratched-x264.json` | The source on a DVD (MPEG-2 at 6 Mbit/s, 576i or 480i by its rate) from a badly scratched disc: scratches along the track lose whole ECC blocks every turn, and the player decodes through the damage, smeared until the next I-picture; lossless H.264 in MKV | anything |
| `dvd-sp-vob.json` | Two outputs: the source recorded on a DVD recorder at SP (MPEG-2 at 5 Mbit/s, 576i or 480i by its rate), played back from a played disc (three fine scratches, all corrected), as lossless H.264 in MKV (`Output`); and the disc's own MPEG-2 stream, written by the Raw Digital Output as a `.vob` with the source's audio (as AC-3, unless it is already AC-3 or MP2) (`VOB`) | anything |
| `hdv-dropout-x264.json` | The source recorded on HDV 1080 (MPEG-2 at 25 Mbit/s, 1440 × 1080, 50i or 60i by its rate) on a worn tape: an error burst every few seconds is too long for the 16-track error correction, and the picture breaks into blocks that smear with the motion until the next I-picture, up to half a second later; a rarely clogging head does the same; through the deck at 1920 × 1080 interlaced, lossless H.264 in MKV | anything |
| `home-video-vhs-x264.json` | A home video as it comes back from a family's tapes: the source as 576i PAL composite, recorded on VHS SP and copied once on a consumer deck (second generation) from a tape recorded on another machine: a few dropouts and edge damage, slightly worn heads, tracking slant and noise toward one edge, wavy verticals; digitised by the ADC, lossless H.264 in MKV | anything |
| `lossless-x264.json` | Lossless H.264 (x264 QP 0) in MKV | anything |
| `minidv-worn-x264.json` | The source recorded on miniDV (DV25, 625 or 525 by its rate) from a worn tape: error bursts past the deck's correction concealed with the previous frame's macroblocks, scattered by DV's shuffling, and a rarely clogging head; decoded, lossless H.264 in MKV | anything |
| `ntsc-480i-x264.json` | The source converted to 720×480 59.94i (NTSC) Y'CbCr 4:4:4, lossless H.264 in MKV | anything |
| `pal-speedup-x264.json` | The source on 576i with every frame kept and played at 25 frames/s (film's PAL speed-up: 24 fps runs 4 % fast), its audio conformed to match by the Audio Conform (resampled, so the pitch rises with it, as a telecine's did; its presets keep the pitch instead), lossless H.264 in MKV with the conformed audio | anything (film rate shows the speed-up) |
| `pal-to-ntsc-analog-x264.json` | 0.4 s of moving edges as PAL composite, converted to NTSC-M composite by a 1970s-style field-store converter (8-bit store, field blend), digitised by the ADC, lossless H.264 in MKV | none |
| `pal-to-ntsc-x264.json` | 2 s of moving edges on 576i converted to 480i 29.97 by a field-blending standards converter (the double image on motion), lossless H.264 in MKV | none |
| `pal60-on-ntsc443-set-x264.json` | 0.4 s of SMPTE bars as PAL-60 composite, digitised by an ADC whose decoder is set to NTSC-4.43 (a mismatched set: same subcarrier, so the burst locks, but V is never switched back, and every other line shows its hue mirrored), lossless H.264 in MKV | none |
| `umatic-dub-x264.json` | The source as 576i PAL composite, recorded on U-matic Low Band and copied once (second generation) to another U-matic deck over the dub link (Y/688 kHz: the chroma stays under), digitised by the ADC, lossless H.264 in MKV | anything |
| `vcd-mpg.json` | Two outputs: the source on a Video CD (MPEG-1 SIF at a constant 1.15 Mbit/s, 352 × 288 or 352 × 240 by its rate), played back from a handled disc (three fine scratches, which CIRC corrects) by a player sending a TV 576i or 480i (each SIF line in both fields), as lossless H.264 in MKV (`Output`); and the disc's own MPEG-1 system stream in the Video CD's 2324-byte sectors, written by the Raw Digital Output as a `.mpg` with the source's audio (as 224 kbit/s MP2 at 44.1 kHz, unless it already is) (`MPG`) | anything |
| `vhs-ep-worn-x264.json` | The source as 480i NTSC composite, dubbed once (second generation) on a consumer deck from a worn EP tape: dropouts, wavy verticals, head-switch skew, worn heads and tracking noise at the bottom; digitised by the ADC, lossless H.264 in MKV | anything |
| `vhs-mesecam-x264.json` | The source as 576i SECAM composite, recorded and played back on VHS SP as MESECAM, digitised by the ADC, lossless H.264 in MKV | anything |
| `vhs-sp-x264.json` | The source as 576i PAL composite, recorded and played back on VHS SP, digitised by the ADC, lossless H.264 in MKV; its audio from the source at consumer alignment (full scale 2 V r.m.s., so a loud file meets the linear track near its maximum output level), through the VHS linear track and digitised by the ADC with the picture (16-bit, dithered), as PCM | anything |
| `web-x264.json` | H.264 High (4:2:0 8-bit), CRF 20, in MP4 | anything (converted to 4:2:0 8-bit) |

The Video File Output converts what its profile can't store (4:2:0 into ProRes 422, 4:2:2 into
H.264 High, DV's 4:1:1, R'G'B'), per field for interlaced material, and `mrvs render` prints a
warning saying so. `--preset Output=…` picks one of its presets (lossless, archive, high_quality,
web, small); `--set` changes any setting after it (`codec`, `profile`, `rate_control`, `crf`,
`bitrate`, `two_pass`, `speed`, `tune`, `level`, `interlace`, …; `mrvs modules` lists them). The
Digital Video Source's parameters all default to keeping the file as it is; `ntsc-480i-x264.json`
shows a raster preset, which scales, fits the aspect (pad by default), converts the frame rate and
interlaces.

```bash
mrvs render examples/web-x264.json -i tape.mov -o tape-web.mp4
mrvs render examples/lossless-x264.json -i tape.mov -o part.mkv --range 1:00..1:30
mrvs render examples/web-x264.json -i tape.mov -o tape.mkv --preset Output=small
mrvs render examples/web-x264.json -i tape.mov -o tape.mp4 --set Output.rate_control=bitrate --set Output.bitrate=4 --set Output.two_pass=true
mrvs render examples/web-x264.json -i tape.mov -o tape.mkv --set Output.codec=x265 --set Output.profile=auto --set Output.interlace=fields
mrvs render examples/archive-prores.json -i phone.mp4 -o phone.mov      # 4:2:0 → 4:2:2, with a warning
mrvs render examples/archive-prores.json -i tape.mov -o tape.mov --set Output.profile=prores_4444 --set Output.audio=pcm
mrvs render examples/ntsc-480i-x264.json -i film.mkv -o ntsc.mkv --set Source.rate_conversion=pulldown
mrvs inspect examples/archive-prores.json -i tape.mov     # nodes, parameters, negotiated formats
mrvs render examples/bars-x264.json -o zone.mkv --set Bars.pattern=zone_plate --set Bars.raster=576i
mrvs render examples/pal-to-ntsc-x264.json -o mc.mkv --set Converter.method=motion_compensated
mrvs render examples/pal-to-ntsc-analog-x264.json -o analog.mkv --set Converter.system=secam
mrvs render examples/pal-to-ntsc-analog-x264.json -o optical.mkv --set Converter.method=optical
mrvs render examples/bw-composite-x264.json -i film.mkv -o bw.mkv --set Source.monochrome=panchromatic
mrvs render examples/vhs-sp-x264.json -i film.mkv -o vhs-lp.mkv --set VHS.speed=lp
mrvs render examples/vhs-sp-x264.json -i film.mkv -o vhs-hq.mkv --set VHS.hq=true --set VHS.chroma_delay=0
mrvs render examples/vhs-ep-worn-x264.json -i film.mkv -o rental.mkv --set VHS.generations=4 --set VHS.clog=0.1
mrvs render examples/minidv-worn-x264.json -i film.mkv -o dv-clog.mkv --set miniDV.clog=0.3 --set miniDV.total_loss=blue
mrvs render examples/minidv-worn-x264.json -i film.mkv -o dv-grey.mkv --set miniDV.concealment=grey
mrvs render examples/dvd-scratched-x264.json -i film.mkv -o dvd-freeze.mkv --set DVD.on_error=freeze
mrvs render examples/hdv-dropout-x264.json -i film.mkv -o hdv-freeze.mkv --set HDV.on_error=freeze
mrvs render examples/dvd-scratched-x264.json -i film.mkv -o dvd-ep.mkv --set DVD.resolution=352 --set DVD.bitrate=1.6
```

A pipeline with several outputs takes one `-o` for each: a file goes to the output that takes its
extension (only the Raw Digital Output takes `.vob`, which leaves `.mkv` to the Video File Output),
and when both would take it, `-o LABEL=FILE` names the output. `--set LABEL.path=FILE` works too.

```bash
mrvs render examples/dvd-sp-vob.json -i film.mkv -o picture.mkv -o disc.vob
mrvs render examples/dvd-sp-vob.json -i film.mkv -o picture.mkv -o VOB=disc.mkv    # repackaged
mrvs render examples/dvd-sp-vob.json -i film.mkv -o picture.mkv -o disc.m2v        # audio to disc.mka
mrvs render examples/dvd-sp-vob.json -i film.mkv -o picture.mkv -o disc.vob --set VOB.audio=never_convert
mrvs render examples/dvd-sp-vob.json -i film.mkv --set Output.path=picture.mkv --set VOB.path=disc.vob
```

The integration tests in `crates/mrvs-cli/tests/cli.rs` render every file here, and check that each
is saved canonically (`MRVS_UPDATE_EXAMPLES=1 cargo test -p mrvs-cli --test cli` rewrites them).
