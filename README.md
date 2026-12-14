# MRVS: Modular Retro Video Simulator

MRVS simulates old video technology (analog signals, VHS and other tape formats, LaserDisc and DVD, DV and broadcast
digital formats, and period cameras) by chaining modules into a pipeline. It models the real systems (carriers,
bandwidths, colour-under, codecs and their failure modes) to reproduce their look, rather than applying a generic
"retro" filter. It is a tool for video nerds who think old video tech is neat.

Pipelines are built in a node-graph GUI and can be rendered from the command line. MRVS targets Windows and Linux.

> **Status:** early development. The pipeline engine, FFmpeg I/O and the CLI work, with a digital file source (scaling,
> chroma subsampling, aspect fitting and frame-rate conversion to the SD and HD rasters), an analog file source (YPbPr
> or RGB with sync, on SD, 240p/288p and HD, as pure analog or through a DAC, in colour or B/W), composite and S-Video encoding (NTSC, PAL
> and their variants, SECAM, and B/W), a composite and S-Video decoder engine (notch, comb, 3D adaptive and Transform PAL Y/C
> separation, burst and sync lock, and a SECAM FM decoder), YPbPr and RGB component links (N10, Betacam and MII levels,
> RGBS/RGBHV sync, per-channel bandwidth, skew and gain, cable loss and noise), RF (vestigial-sideband modulation on
> systems M to L, signal strength and snow, ghosts, co-channel, adjacent-channel and impulse interference, modulator
> quality, and a receiver with fine tuning, synchronous or envelope detection, AGC and overload), a TBC and frame
> synchroniser (line or full correction, dropout compensation, a frame store), an analog standards converter (NTSC ↔ PAL ↔
> SECAM: colour transcoding, or 525 ↔ 625 through a field store or optically, a camera filming a monitor, with period presets), a colour-under tape engine and VHS (SP/LP/EP on NTSC, PAL, PAL-M, PAL-N and MESECAM, and VHS HQ: FM luma with level-dependent emphasis, colour-under chroma with the crosstalk-cancelling phase scheme and comb, head losses, azimuth crosstalk and tape noise; dropouts, time-base errors, head switching, tracking, head wear and clogs; consumer to pro decks with DOC, TBC, noise reduction and chroma delay; up to 10 generations; presets), a DV engine and miniDV/Digital8 (DV25 through FFmpeg's `dvvideo`, 525 4:1:1 and 625 4:2:0 with DV's line-sequential chroma, 4:3 and 16:9; error bursts along the tracks, C2 error correction and head clogs; the deck's previous-frame concealment scattered by DV's macroblock shuffling, or errors shown grey; freeze, blue or black on a lost frame; decoded picture and `.dv` stream; presets), an MPEG engine and DVD-Video (MPEG-2 MP@ML through FFmpeg's `mpeg2video` under the DVD-Video Book's rules: 720, 704, 352 and SIF rasters, 4:3 and 16:9, VBR or CBR, one or two passes, GOP structure, film with soft 2:3 pulldown; a compliance check; presets from a Hollywood disc to a recorder's SLP; scratches across or along the spiral track, disc rot and the drive's RS-PC error correction with its 6.35 mm cliff, by ECC block; a player that decodes through damage until the next I-picture or freezes; decoded picture and `.vob`/`.m2v` stream), a raw digital output writing those streams as they are (`.dv`, `.vob`, `.m2v`, or repackaged into MKV, MOV, MXF…, with the source's audio in the file or a `.mka` sidecar), A2A, ADC and DAC converters (receiver, encoder, Y/C separator, decoder and transcoder box; 13.5 MHz/4fsc
> sampling with anti-aliasing, clamp, AGC and 8/10-bit quantisation; digital to any analog form), crop/pad, resize
> and standards conversion utilities (field drop/repeat, field blend, motion-compensated), a file output and test-pattern sources (digital and analog), plus a
> measurement harness for validating modules. The simulation modules are being built in the order in the
> [issue tracker](https://github.com/aasulvva/MRVS---Modular-Retro-Video-Simulator/milestones).

## Documentation

- [Specification](docs/SPEC.md): signal types, modules and supported formats
- [Impairment guide](docs/IMPAIRMENTS.md): what every damage setting looks like, what causes it, and what its values do, with stills
- [Architecture](docs/ARCHITECTURE.md): stack, signal model, shared engines and references
- [Development setup](docs/DEVELOPMENT.md): toolchain, FFmpeg and everyday commands

## Download

Builds for each release are on the [Releases](https://github.com/aasulvva/MRVS---Modular-Retro-Video-Simulator/releases) page:

- **Windows** (`mrvs-…-windows-x86_64.zip`): unzip anywhere and run `mrvs-gui.exe`, or `mrvs.exe` from a terminal.
  FFmpeg is included.
- **Linux AppImage** (`MRVS-…-x86_64.AppImage`): make it executable and run it to open the GUI; `./MRVS-….AppImage mrvs
  render pipeline.json -i in.mp4` runs the CLI. FFmpeg is included. Needs glibc 2.35 or newer (Ubuntu 22.04 and later).
- **Linux tarball** (`mrvs-…-linux-x86_64.tar.gz`): `bin/mrvs` and `bin/mrvs-gui` for the FFmpeg 8.x your distribution
  provides. Some codec options need a GPL FFmpeg with libx264 and libx265: `mrvs info` lists any encoder that is missing,
  and the GUI greys out codecs your FFmpeg lacks. Fedora's `ffmpeg-free` has neither; RPM Fusion's `ffmpeg` has both.

The bundled FFmpeg is a GPL build; each archive's `FFMPEG.md` says where its exact source is and how it was configured,
and `THIRD-PARTY-LICENSES.html` lists the Rust crates built in.

## Quick start

To build from source instead: with Rust, libclang and FFmpeg 8.1 development files installed (see [DEVELOPMENT.md](docs/DEVELOPMENT.md)):

```bash
cargo run -p mrvs-cli -- info
```

## GUI

```bash
cargo run -p mrvs-gui [pipeline.json]
```

Build a pipeline by adding modules from the palette (or right-clicking the graph) and dragging connections between
their ports. Ports are coloured and shaped by signal type (`[DIGITAL-VIDEO]`, `[ANALOG-VIDEO]`, `[RAW-VIDEO]`), and a
connection between different types is refused with the reason. Selecting a node shows its parameters, presets and
resets: only the ones that apply with the node's other settings (no DAC settings in pure analog mode, no ProRes
settings with x264), with what a special value means (`0`: as it comes, auto, none), the typical range, and what each
preset sets. Each node shows its key modes (VHS's tape speed, the source's mode) and, once the pipeline has been
checked, the format on each port; analog connections are labelled with their signal form (View menu). File →
Examples opens the example pipelines. The GUI saves the same pipeline files `mrvs render` reads.

While you edit, the pipeline is checked in the background: a node whose settings imply a conversion (4:4:4 into a
4:2:0 profile, say) gets a ⚠ with the reason, and the status bar says what still stops it rendering (an input or
output file not set, a codec your FFmpeg lacks; such codecs are greyed out in the parameters). Render → Render…
(Ctrl+R) picks the input and output files, the part to render and the seed, then renders in the background with
progress and Cancel. It renders exactly what `mrvs render pipeline.json` renders from the saved file.
Its Details show what each module costs, and which one is the bottleneck.

The preview under the graph shows the selected node's output (📌 keeps it on one node; an analog signal is shown
through a default ADC). Scrub the timeline, or step with ← → (a frame) and Shift+← → (a field). It updates when you
change anything the node depends on; Fast quality halves the analog sample rates for quicker updates. Its Cost menu
shows where the preview's time goes. Waveform and Vectorscope open a column of scopes beside the picture (click a
line of the picture to look at that line only); its Full raster view shows an analog signal's every line, sync and
burst included, with the tape's dropouts marked. A/B keeps the node as B so you can compare it with another, split
by a line you drag or side by side. Audio meters the node's audio beside the picture: each channel's sample peak with
a clip light, a peak hold, the momentary loudness (LUFS), and a red mark where a tape overloads (its MOL). Choose an
audio port as the output to see its waveform, a block a frame.

## Command line

`mrvs render` runs a pipeline saved by the GUI (see [`examples/`](examples/README.md)):

```bash
mrvs render pipeline.json -i input.mov -o output.mkv \
    [--range 1:00..1:30] [--preset Node=preset]... [--set Node.param=value]... [--seed N] [--threads N] [-y]
```

- `-i` and `-o` set the pipeline's file input and output. Relative paths stored in the file are relative to it.
- `--range` renders part of the input (video and audio): `START..END` in seconds or `[hh:]mm:ss`, either side
  optional (`90..`, `..2:00`, `10:20.5`).
- `--preset` applies one of a node's presets (`mrvs modules` lists them), and `--set` then changes a parameter, or
  sets one of Simple mode's scales to a level from 0 (pristine) to 7 (`--set VHS.tape=5`); the node is its label or
  id. A `--set` of a parameter (or option) that doesn't apply with the node's other values is
  done, with a warning saying when it would. `--seed` sets the pipeline seed.
- Conversions a module makes that its settings didn't spell out (chroma resampled for a codec profile, say) are
  printed as warnings.
- An existing output is only overwritten with `-y`. Errors exit with code 1.

Other commands: `mrvs inspect pipeline.json [-i input]` (nodes, parameters and negotiated formats),
`mrvs validate pipeline.json` (checks a file), `mrvs modules [TYPE] [--json]` (module types and their parameters, with when each applies, its typical range and
special values, what each damage setting looks like, its cause and value guide, and the presets),
`mrvs guide` (the [impairment guide](docs/IMPAIRMENTS.md) as Markdown) and
`mrvs info` (FFmpeg and encoders).

## Licence

MRVS is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
