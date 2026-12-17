# MRVS — Architecture and tooling

How MRVS is built. [SPEC.md](SPEC.md) covers what it does.

## 1. Stack

| Concern | Choice | Why |
|---|---|---|
| Language | **Rust** (stable) | The work is heavy DSP: tens of millions of samples per second through filters, FM modulators and demodulators. Rust gives C++ speed, SIMD, and safe threading across lines and fields. It builds one binary for Windows and Linux. The closest prior art, ntsc-rs, is written in Rust. Go was considered but has weak SIMD and GUI options. |
| Parallelism | `rayon` | Lines and fields are independent work units. |
| SIMD | `pulp` or `wide` | Runtime-dispatched SIMD on stable Rust for the FIR, mixing and resampling inner loops. |
| FFT and filter design | `rustfft`, `realfft` | FFT convolution for long FIRs, plus windowed-sinc, Hilbert and analog-prototype (causal LC) filter design. |
| Video I/O and codecs | **FFmpeg 7/8** through `ffmpeg-the-third` | Decodes any input. Its encoders and decoders are the real codecs for the formats: `dvvideo` (DV25, DV50 and DVCPRO HD, all checked to encode with FFmpeg 8.1), `mpeg1video` and `mpeg2video`. The Video File Output uses `libx264`, `libx265` and `prores_ks`, all checked with interlaced 4:2:2 input. Its muxers cover DV, MPEG-PS (VOB), MPEG-TS and MXF. |
| GUI | `egui`/`eframe` (wgpu backend) and **`egui-snarl`** | An immediate-mode GUI with a typed, serialisable node-graph editor. Previews are wgpu textures. |
| CLI | `clap`, `indicatif` | |
| Pipeline files | `serde`, `serde_json`, `schemars` | A versioned JSON schema with migrations. |
| Randomness | `rand`, `rand_pcg`, `rand_distr` | Seeded and deterministic per node, field and line, so output does not depend on thread scheduling. |
| Tests and benchmarks | `cargo test`, `criterion`, and golden test vectors | |
| CI and packaging | GitHub Actions (Ubuntu and Windows), `cargo-dist` or zip with FFmpeg DLLs, AppImage | |

**Developer setup:** rustup (stable), FFmpeg 7/8 development libraries (`ffmpeg-devel` on Fedora; on Windows
the BtbN shared builds or vcpkg), clang/libclang for bindgen, and pkg-config.

## 2. Crate layout

```
crates/
  mrvs-core      signal types, timing and standards tables, the node trait, the graph executor, the parameter system
  mrvs-dsp       FIR (real and complex)/IIR, resampling, FM mod/demod, Hilbert transform, noise generators, delay lines,
                 tracking loops (PLLs), 2D/3D tile FFTs, frequency-sampled impulse responses and FIR designs,
                 linear and level-dependent emphasis; audio: tape EQ, level detectors, the transport (wow and
                 flutter), saturation, self-erasure, hiss, hum and dropouts, companders (dbx, CX, Hi-Fi,
                 BTSC, Dolby B and C) and NICAM companding
  mrvs-video     colour maths (BT.601/709), `[DIGITAL-VIDEO]` conversion (chroma, scaling, aspect, frame rate,
                 crop and pad, motion-compensated standards conversion), the SD
                 and HD raster and sync generator, analog component output (pure analog and DAC), the ideal
                 and the realistic composite/S-Video encoders and their modules, the composite/S-Video
                 decoder and Y/C separator, the component link (YPbPr/RGB conversion, levels, sync and
                 errors) and its modules, the ADC, the converter modules (A2A, ADC, DAC), test patterns and
                 their source modules, SECAM, and the RF modulator and receiver
  mrvs-measure   measurements, the response harness and golden snapshots (a dev-dependency for tests)
  mrvs-io        FFmpeg decode/encode/mux, audio in and out of the graph, and pass-through
  mrvs-tape      analog tape engines (colour-under and direct FM so far; component CTDM to come), the tape's
                 and the deck's impairments, the deck around an engine (Y/C split, DOC, TBC, NR, picture
                 control, generations), per-format parameter sets (VHS, S-VHS, Video8, Hi8, Betamax, ED Beta, U-matic) and their format
                 modules
  mrvs-digital   digital tape and disc engines (the DV engine: FFmpeg `dvvideo`, the DIF structure and its
                 macroblock shuffling; the MPEG engine: FFmpeg `mpeg1video` and `mpeg2video`, rate control, two
                 passes, soft pulldown, the elementary stream's headers and a format's rules; intra-DCT to come),
                 damage and concealment, per-format parameter sets (DV25, DVCPRO, DVCPRO50, DVCPRO HD, DVD,
                 Video CD, Super Video CD), optical discs as a medium (sector layout, DVD and CD geometry, scratches, rot, RS-PC
                 and CIRC) and their format modules (miniDV, Digital8, DVCAM, DVCPRO, DVCPRO50, DVCPRO HD,
                 DVD-Video, Video CD, Super Video CD)
  mrvs-camera    camera simulation
  mrvs-frontend  what the two front ends share, so a pipeline renders the same from either: the registry of
                 built-in module types, stored relative paths, the path parameters a render fills in, render
                 ranges, and rendering (output checks, the run, removing a failed run's files)
  mrvs-cli       binary `mrvs`
  mrvs-gui       binary `mrvs-gui`: the node-graph editor
```

## 3. Signal model

### `[DIGITAL-VIDEO]`
Planar `f32` frames carrying their plane layout, subsampling, chroma siting, bit depth, range, scan type, frame
rate, pixel aspect ratio and colorimetry. The work unit is a **field** for interlaced material and a **frame** for
progressive material.

- Samples are **signal-normalised**: Y' and R'G'B' are 0.0 at black and 1.0 at nominal white, and Cb/Cr run from
  −0.5 to +0.5. Values below black and above white are kept. Limited/full range only applies when converting
  to and from integer codes (BT.601/709 quantisation); limited-range export clamps to the legal codes (1–254
  in 8-bit, 4–1019 in 10-bit), since the extremes are reserved for timing references.
- A frame of zeros is black in every colour model.

### `[ANALOG-VIDEO]`
- The waveform is stored as **`f32` volts**, one buffer per channel: 1 for CVBS, 2 for RF (I and Q) or Y/C, 3 for YPbPr or RGB, plus 1 for separate composite sync (RGBS) or 2 for separate H and V sync (RGBHV: H, then V).
- Each buffer holds the **whole raster**, including H and V blanking and sync. Sync must be present so that timebase errors, head switching, sync loss and the TBC can all be simulated.
- **Fields are whole lines**, split the way ld-decode does: 525 lines become 263 + 262, 625 become 313 + 312. The half lines are part of the waveform content. Progressive standards (240p, 288p, 720p, 1080p) use the whole frame as one unit.
- Sampling is **line-locked at N × 13.5 MHz** for SD (858 samples per line at 525/59.94, 864 at 625/50). HD uses N × 74.25 MHz (or 148.5 MHz for 1080p50/60, and /1.001 for the 59.94 family). N is chosen per module: 2× (27 MHz) is enough for composite and S-Video, 4× (54 MHz) or more for FM tape and disc channels.
- **Line timing:** sample 0 of every line is **0H**, the 50% point of the sync's leading edge, which is also where the subcarrier phase is defined. Active video starts `zero_h_to_active` later. In the vertical interval, the equalising and broad pulses are positioned from line 1's 0H.
- The colour subcarrier is generated from a **continuous analytic phase**, so it is not tied to the sample grid. The phase at any sample is computed **exactly in integers** from the absolute line number and the subcarrier's cycles per line as a fraction (NTSC 455/2, PAL 709379/2500, PAL-M 909/4, PAL-N 573129/2500; the hybrids PAL-60 and NTSC-4.43 101441197/360000, NTSC-50 2520/11; B/W 525 and B/W 625 have none: `ColorSystem::subcarrier` and `fsc` are `None`, as `burst` is for them and SECAM). This keeps the NTSC 4-field and PAL 8-field sequences and the PAL 25 Hz offset exact over any stream length. The origin, phase 0 of the +U reference at 0H of the stream's first line, is SMPTE 170M's colour field I (SC/H 0°) and EBU D 23's PAL field 1.
- **Metadata:** line standard, colour system, signal form, sample rate, field index (for the subcarrier phase), levels (7.5 IRE setup for NTSC-M and B/W 525, 0 for NTSC-J, PAL and B/W 625; for YPbPr also the Pb/Pr peak, ±350 mV on N10 and different on Betacam and MII), and sync type (embedded, tri-level, sync on green, separate, separate H and V).
- **Normalising** a channel: Y' and R'G'B' are (v − gate·black)/(white − black), where the blanking gate takes a setup pedestal with it; Pb and Pr are v / (2 × the Pb/Pr peak) (`Levels::volts_to_colour_difference`).
- **Timebase errors** are per-line fractional delays, applied by windowed-sinc resampling.
- **Dropouts** are a map of spans (line, first sample, end) on the field, sorted and merged: what a deck's dropout detector would flag, for a TBC's dropout compensator. Modules that make a field from an input with the same lines carry it with the timing offsets (`AnalogField::copy_playback_from`; rescaled to another sample rate), the decoder moves it with its vertical sync, and the ADC drops it. It is carried through RF too, a simplification (a real flag needed its own cable).
- **RF** is simulated as a complex baseband envelope (I and Q), in volts at a 75 Ω input, with the vision carrier at 0 Hz, on the composite signal's grid. The real carriers (VHF/UHF) are never sampled; a tuning offset moves the receiver's IF response along the envelope's spectrum. See "RF" below.

### `[RAW-VIDEO]`
Encoded packets, codec parameters and container hints. Damage is applied here, in the format's real unit (DIF
block, TS packet or DVD sector), before decoding.

### `[DIGITAL-AUDIO]` and `[ANALOG-AUDIO]` (`mrvs_core::signal::audio`)
- Both are **`AudioBlock`s** of planar `f32` channels (mono or stereo) on an `AudioClock`: the sample rate (8 to
  192 kHz), the layout and the **block rate**, which is the unit rate of the video the audio goes with (fields per
  second for `[ANALOG-VIDEO]` and interlaced material, frames per second otherwise), so a format pins its pairing.
- **`[DIGITAL-AUDIO]`** is PCM: ±1.0 is 0 dBFS (full scale), every sample a whole number of steps of its bit depth
  (8 to 24), never beyond full scale. **`[ANALOG-AUDIO]`** is volts, with headroom above line-up for analog stages
  to saturate into. A converter maps one to the other at an **`Alignment`**: EBU R68 (line-up 0 dBu, `DBU_VOLTS`
  = 0.7746 V r.m.s., is −18 dBFS, so full scale is +18 dBu, 8.72 V peak), SMPTE RP155 (+4 dBu is −20 dBFS, full
  scale +24 dBu) or consumer (full scale 2 V r.m.s.); `Alignment::full_scale_peak_volts` is the scale.
  `AnalogAudioFormat::alignment` is the alignment of the DAC that made the volts (`None` if none did): analog
  stages pass it on, and a consumer deck reads it to warn of a broadcast-aligned source.
- **Cadence:** block *k* starts at sample `first_sample(k) = round(k · sample_rate / block_rate)` (half up, exact in
  `i128` from the rate's fraction) and is `first_sample(k + 1) − first_sample(k)` long. Being closed-form, it can't
  drift: 48 kHz at 29.97 is 1602, 1601, 1602, 1601, 1602 (SMPTE 272M), 44.1 kHz at 29.97 is 147 147 samples per
  100 frames; a test sums 24 hours of blocks at every pairing of audio and video rate.
- **Blocks carry absolute positions** (`block_index`, `first_sample`), as an `[ANALOG-VIDEO]` field carries its
  `field_index`: a ranged run's audio starts at the range's first unit, and seeds hang on node, block and channel
  (`ctx.seeder.rng(block_index, channel)`).
- The ideal converters (`mrvs_video::modules::audio_convert`) map volts to PCM and back at their alignment; the
  ADC clips at full scale and quantises, with TPDF dither seeded per block and channel. The video ADC and DAC (#201)
  carry optional audio ports with the same conversions: the ADC on its own seeder stream, the DAC re-cutting to a
  block per output field (`Recut`), as the analog standards converter does. The Analog Video Source's audio is
  `[ANALOG-AUDIO]` through `to_volts` at its own alignment (Consumer by default).
- The conform (`mrvs_video::modules::audio_conform`) changes the block rate: output sample *n* is from input
  position *n · out_rate / in_rate*, counted from the stream's start (`RateConverter::starting_at`, or the
  `Stretcher`), so a ranged run joins the same stream. It emits block *k* once it has its samples (a block or two
  late: the kernel's and the segments' lookahead) and never more blocks than it was given; `finish` feeds silence
  for the last ones. The output is rounded to the input's bits.
- The audio line (`signal.audio_line`, `mrvs_video::modules::audio_line`, #98) is the analog cable between two
  machines, `[ANALOG-AUDIO]` in and out. In order: polarity; capacitive crosstalk (each side leaks into the other
  through a first-order high-pass with its corner at 20 kHz, scaled to the separation set at 1 kHz, so it rises
  6 dB an octave through the band); the channels (stereo, or mono: (L + R)/2, left or right, which makes the
  output's layout mono); the gain (sending nominal − receiving nominal + trim, consumer −10 dBV = −7.78 dBu, pro
  +4 dBu); the low cut (a bilinear first-order high-pass, pre-warped at its corner) and high cut (a matched-z
  first-order low-pass: an impulse-invariant pole and zeros fitted to the analog magnitude at dc, fs/4 and Nyquist,
  within 0.5 dB to 0.75 of Nyquist where a bilinear one falls away); a soft clip at the input's headroom; hum
  (`noise::Hum`, phase from the stream's sample 0, the same on both sides) and white noise seeded per block and
  channel. Hum and noise are levels below line-up as the meters read them (noise in the 22 Hz–22 kHz band), so the
  settings read back within 0.5 dB. Neutral stages are skipped, so the defaults copy the blocks bit for bit; the
  filters run sample by sample, so how the stream is cut into blocks changes nothing, and a ranged run settles
  within its first block.

### Modules and execution
- **Modules** (`mrvs_core::module::Module`) are stateful stream processors with typed ports. Each one:
  - negotiates its output formats once in `configure`;
  - then handles one unit at a time (`process`, or `generate` for sources);
  - flushes in `finish`;
  - and, if it has a lot left to emit at the end (a two-pass encoder's whole second pass), streams it from `drain`,
    which the executor calls after `finish`, when there is room downstream, until it returns `Flow::Done`.
  
  Any call may emit any number of units: a DAC emits two fields per frame.
- **Temporal context** (previous and next fields, for comb filters, DV concealment and tube lag) is kept by the module itself with the `History` helper. A module that needs the next field emits each unit one call late.
- **Units travel as `Arc<Signal>`.** Fan-out shares them without copying, and a module that edits in place takes ownership with `Arc::unwrap_or_clone`, which only copies if the unit is shared.
- **Parameters** are typed specs with units, ranges, groups and an advanced flag, so the GUI panels and CLI `--set` can be generated from them. Presets apply atomically.
- **Parameter hints** (`ParamSpec::hints`, `mrvs_core::module::hints`) are for the front ends and never change what a module does:
  - *when it applies* (`When`: an enum or bool parameter's value, a numeric one above a number, and `All`/`Any`/`Not` of those), and *when each option of an enum applies*. The DAC's settings apply in DAC mode, ProRes's with ProRes, an H.264 profile with x264, a PAL system on 625 lines, a ghost's settings with that many ghosts;
  - a *special value* with a meaning of its own (`0`: "as it comes", "auto", "none");
  - the *typical range* (real equipment or normal use, inside the limits; values outside it are allowed, for exaggeration);
  - whether it is a *key mode* (VHS's tape speed and deck, the analog source's mode), shown on the node;
  - the *guide* (#142): what the effect *looks like*, its real-world *cause*, and value anchors (`(value, what you see)`, ascending), the scale from mild to ruined. `guide_anchor(value)` is the anchor that describes a value. `Preset::description` says what a preset recreates. The GUI shows them in the tooltip and as ticks under the slider, `mrvs modules` and `mrvs guide` print them; the guide's text was checked against renders of each anchor (`scripts/impairment_stills.py --sheets`).
  
  Modules add them where they declare their parameters (the builders `only_when`, `option_only_when`, `special`, `typical`, `key`, `looks_like`, `cause`, `guide`, or `hint(specs, ids, f)` for shared sets, so `settings.rs` hints its encoder and decoder settings once for every module that has them). Registering checks them (`check_hints`): conditions name the type's own parameters and their real options, special values, typical ranges and guide anchors are legal (anchors ascending, every text and preset description non-empty), and the defaults (and every preset over them) leave each enum on an option that applies. `Params::applies`, `option_applies` and `fix_options` (each option that stopped applying back to its default, or the first that applies) are what the front ends use. A test keeps every example free of values that don't apply.
- **Macros** (`ModuleDescriptor::macros`, `mrvs_core::module::macros`, #142): Simple mode's scales. A `Macro` has an id (unlike any parameter's), eight `Level`s (label and what you see) and `values(&Params, level)`, the parameters a level sets, which may depend on the node's other settings (the source's bandwidth on its raster); modules write them as tables (`row`, `NaN` leaving a parameter out, as a ghost's level where there are none). `Params::apply_macro` sets a level all or nothing, like a preset; `Macro::level` is the first level whose values the node has, `None` for Custom. Nothing stores a level: files hold the parameters. Registering checks them (`check_macros`): on the defaults and every preset, each level sets only the macro's own parameters to legal values. A test checks that the levels only get worse, level 0 is at least as clean as the defaults (a special value, "none" or "auto", counting as clean), each level reads back as itself, and the defaults sit on a level.
- **Path parameters** (`ParamKind::Path { role }`) name files. The role (`Input` or `Output`) is how the CLI finds what `-i` and `-o` fill in: input-role paths on source nodes and output-role paths on sink nodes. An empty path means "not set".
- **The registry** maps stable ids (`format.vhs`) to descriptors and factories. Factories must be cheap: heavy setup belongs in `configure`.
- **A `Graph`** (nodes and edges, what pipeline files store) builds into a `Pipeline`. Building checks ports and signal kinds, requires one connection per input, rejects cycles, and negotiates every edge's format. Errors name the nodes involved.
  - **Optional inputs** (`PortSpec::optional`, the Video File Output's audio): may be left unconnected. Such a port is closed and empty from the start in both executor modes (`PipelineNode::input_edges` holds `None` for it), `configure` gets formats only for the connected inputs, in port order, and `Module::connect` says which they are. The GUI draws an optional pin hollow; `mrvs modules` marks it "(optional)". Progress counts video units only, so wired audio doesn't double it.
  - `Graph::check` runs only the structural checks, without configuring anything, so it never opens media.
  - `Graph::build_with` takes render-wide options (`BuildOptions`). Before `configure`, every module gets `Module::setup(&Setup)`: the render range (`--range`, which sources honour), the quality, and the input files of the source nodes (so an output can pass the source's audio through). The default `setup` ignores it. Then `Module::connect(&Connections)` says which of its ports are connected (an output may have none; a preview's tap counts), so a module can skip work nobody takes: the file sources decode their audio only when their audio output is connected.
  - **Ranges keep absolute numbers.** A ranged run's units are numbered as in the whole run: a file source seeks to its first frame, and the analog renderers (the analog source, the DAC, the analog test pattern) start their field count at `TimeRange::first_unit × fields per frame`. Seeds hang on node, field and line, so a ranged render is that slice of the whole render once the stateful modules (loops, recursive NR, the deck's previous field) have had a frame to settle; the preview relies on it.
  - **Quality** (`module::Quality`): `Full` renders, `Fast` is the preview's speed mode. The modules with an `auto` oversampling halve it (`Quality::multiplier`: the analog source's, DAC's and test pattern's ×4 to ×2, the colour-under engine's RF ×4 to ×2, still above every FM carrier's band); everything else ignores it.
  - **Taps** (`Graph::build_tapped(registry, options, taps, tap)`): the graph pruned to what the tapped ports depend on (so downstream outputs never open their files), built without needing a sink, with an internal sink on each tapped port that hands its units to the `TapFn`. The preview is built this way. `Graph::build_with_taps` is the full build (sinks and all) with the same internal sinks fanned out beside the real edges; a render measures its sinks' audio this way.
  - `configure` must not create files or have other side effects, so `inspect` and `validate` are safe. Outputs open their files on the first unit.
- **The executor** has two modes:
  - *sequential*: one thread steps the nodes in order;
  - *pipelined*: one thread per node, connected by bounded channels; renders and the preview use it.
  
  Both run module calls in a rayon pool of the configured size, keep memory bounded by queue capacity, check every emitted unit against its negotiated format, turn panics into errors, and support cancellation and progress.
- **Cost per node:** given `RunOptions::stats` (an `Arc<RunStats>` the caller keeps), the executor times every module call and counts units in and out, per node (`RunStats::snapshot() -> Vec<NodeCost>`, readable while the run goes). A call's wall time includes the rayon work it fans out, so in pipelined mode the node with the most busy time is what limits the run (`graph::bottleneck`, with its share of all the nodes' time). The render window and the preview show it.
- **Determinism rule:** a module's output may depend on the order of units within each input port, never on arrival order across ports. Under that rule both modes and any thread count give bit-identical output, and a test enforces this.
- **Pairing inputs** (`mrvs_core::module::pair`): the executor doesn't feed a module's inputs in lock-step, so a module that takes video and its audio (a deck, a disc, an RF modulator) buffers each port and takes them out in pairs. `Lockstep<A, B>` does that for any two ports; `AvPair` does it for video and audio and checks them as they go: `check_av_formats` in `configure` (the block rate is the video's unit rate), consecutive block indices, and an `[ANALOG-VIDEO]` field's index equal to its block's. Both always take what they're given, so a join never holds up the queues feeding it, and the output depends only on the order within each port. A test joins a hoarded audio stream to its video in both modes and at 1 and 4 threads.

### Pipeline files and seeding
- **Pipeline files** (`mrvs_core::file`) are versioned JSON:
  - `{ "mrvs_pipeline": 2, "seed", "nodes", "edges", "gui" }`;
  - parameters are stored by stable id;
  - the JSON Schema is committed in `docs/schema/`.
- **Every parameter value is stored**, not just the changed ones, so changing a default never changes an existing pipeline.
  - A parameter missing from a file (one added later) takes its default.
  - So **a new parameter's default must reproduce the module's old behaviour.**
- **Saving is canonical:** nodes, parameters and edges are sorted. Saving a loaded file reproduces it byte for byte.
- **Old formats are upgraded on load** by a chain of migrations, one per version (`file/migrate.rs`).
  - Format 2 (#23): the Video File Output's `preset` parameter became its codec parameters. The migration writes each old preset out as the full set of values it stood for at format 2 (hard-coded: later changes to the descriptor presets must not change old files), with `dither` off, as format 1 rounded. A test in `mrvs-io/tests/modules.rs` checks each migrates to what the descriptor preset of the same name sets.
  - A fixture of every past version stays in `crates/mrvs-core/tests/fixtures/` and must keep loading.
  - Files from a newer MRVS are rejected with a clear message.
- **Loading is strict by default:**
  - unknown modules are always an error;
  - unknown parameters and invalid values are errors too, unless loading is lenient, in which case they become warnings and the defaults are used;
  - errors name the node.
- **Seeding:** all randomness comes from `ctx.seeder`:
  - `ctx.seeder.rng(field, line)` gives one generator per line;
  - `field_rng(field)` gives per-field decisions;
  - `stream(tag)` gives independent random processes in the same module.
  
  Each generator (PCG64-MCG) is derived from (pipeline seed, node id, stream, field, line) with a fixed SplitMix64 mix. So:
  - output doesn't depend on thread scheduling, executor mode or the other nodes in the graph;
  - golden-value tests lock the derivation, and a golden-hash test that runs on Linux and Windows locks the output.
- **Rules for seeded code:**
  - never use another source of randomness;
  - don't let results depend on the order in which parallel work finishes;
  - avoid platform maths functions (`sin`, `exp`, …) where bit-identical output across machines matters, or check them with a golden test.

### DSP conventions (`mrvs-dsp`)
- **Precision:** samples are `f32`. Filter design and IIR state are `f64`, because low corners at high sample rates (emphasis around 100 kHz at 54 MS/s) are ill-conditioned in `f32`.
- **Alignment:** block filters work in "same" mode, so the output is aligned with the input (the group delay is removed; for a causal `Fir::from_analog` design, the delay its `Align` names: the DC group delay, or none) and the edges are extended with the edge sample. Streaming forms (`FirStream`, delay lines, the FM modulator) keep state, so splitting a stream into chunks doesn't change the output.
- **Threads:** `Fir::apply` on a long input (a field) filters in parallel in the caller's rayon pool: direct-form outputs in chunks, overlap-save in fixed runs of blocks, so the result is the same bit for bit on any number of threads.
- **Allocation:** nothing allocates in inner loops. Processing writes into caller-provided slices. Filters are `Sync` and can be shared between threads; each thread keeps its own scratch buffers.
- **Bit-identical output on every machine:**
  - design maths uses the pure-Rust `libm`, never the platform's maths library;
  - per-sample maths uses MRVS's own polynomial `sin_cos_turns` and `atan2`;
  - SIMD comes only from auto-vectorisation of loops with a fixed summation order;
  - FFTs use rustfft's scalar path, since its AVX/SSE/NEON paths are chosen at run time and could differ between machines.
  
  A golden checksum test, run on Linux and Windows CI, guards all of this.
- **Rate conversion for audio** (`resample::RateConverter`): streams from one integer rate to another (44.1 → 48 kHz) on the `Interpolator`'s kernel, band-limited to the lower Nyquist. Output sample *n* is the input at *n · from / to*, the position in exact integers, so the output is exactly ⌈len · to / from⌉ samples however the input is cut into blocks, and never drifts; zeros before and after the input. Equal rates copy. `starting_at` joins a stream part-way (a ranged render), the positions still counted from its start; any integer pair in the rates' ratio will do (block rates for the conform's speed).
- **Time-stretching** (`stretch::Stretcher`): WSOLA. 20 ms periodic-Hann segments at a 10 ms output hop (overlapping halves sum to one); segment *j* starts near input *j·H · from / to* (exact integers, so no drift), moved up to ±5 ms to the start whose first half best matches the natural continuation of the segment before (normalised cross-correlation of the channels' sum, so all channels move together). Ties go to the start nearest the nominal one. It works on what it has been given and needs no more than its lookahead, so the cuts in the input don't change the output.
- **Audio building blocks** (#96; the audio formats build on them):
  - *Equalisation* (`eq`): a tape standard's record EQ is its flux curve, N(s) = (1 + sτ_lf) / (sτ_lf (1 + sτ_hf)) (IEC 3180/120 and 3180/70 µs cassette, NAB 3180/50 µs, IEC 70 and 35 µs reel), the LF rise levelling off 20 dB up; playback is its inverse. FM emphasis (50, 75 µs) is a `LinearEmphasis` shelf levelling off 20 dB up. Pairs share the bilinear pre-warp, so they invert to rounding (a test runs each pair on samples: within 0.05 dB, 20 Hz–20 kHz); at 48 kHz the warp leaves the curves themselves up to about 1.5 dB high near the top of the band.
  - *Level detectors* (`detector`): peak, r.m.s. and syllabic (r.m.s. with a second smoother ten times slower, reading the larger: a programme-dependent release), one-pole attack and release on `f64` state. `tick` returns the level before the sample, so a gain from it depends only on the past and a decoder can solve for its input exactly.
  - *Transport* (`transport`): the tape's displacement as a sum of sinusoids (Hz, share) with phases fixed for the tape. Video reads it as timing error (the colour-under decks' wow); `WowFlutter` plays audio back at the displaced position (the `Interpolator`, streaming behind a fixed latency), so pitch follows the speed. `with_weighted_flutter` sets the IEC 60386 weighted peak speed deviation: the components' weighted amplitudes summed, the peak they reach together, which the meter reads over a few seconds (a test: within 1% of the setting for single and mixed components). `flutter_weighting` lives here and `mrvs-measure` uses it.
  - *Tape* (`tape`): `Saturation` is L·tanh(x/L), L set so a sine at MOL gives 3% third harmonic; `HfSelfErasure` is a first-order shelf whose cut follows the HF envelope. In `noise`: `Hiss` (Gaussian through a 511-tap FIR from (Hz, dB) points, primed so it starts at level, block-independent), `Hum` (mains and harmonics, phase continuous from the stream's start), `Dropouts` (a gain envelope with raised-cosine ramps, state carried across blocks).
  - *Companders* (`compander`): a fixed pre-emphasis, then stages, each a gain cell driven by a level detector that reads the cell's input through a sidechain filter; the law is ratio:1 around a reference, within gain limits. A cell is wideband (signal × gain) or spectral (a first-order shelf whose HF gain is the law's gain). The decoder runs the inverse cells in reverse, its detectors reading the cells' outputs: the gain comes only from past samples and the cell is linear at each sample, so it solves its loop exactly and encode → decode inverts to rounding (a test: flat within 0.5 dB, 100 Hz–10 kHz, −60…0 dB, for each system). Systems: dbx Type I and II, CX (2:1 above a threshold, linear below), VHS / Beta Hi-Fi, BTSC (fixed 390/20 µs emphasis, wideband and spectral stages). Their constants approximate the published descriptions, not the circuits. `Mistracking` (level and HF error before the decoder) decodes multiplied by the ratio: +2 dB reads +4 dB at 2:1.
  - *Dolby B and C* (`dolby`): sliding-band stages of the same `Compander`. A stage adds k·s to the signal (k sets the most boost, 10 dB), s being the input through a first-order high-pass whose corner slides up as s passes a threshold re Dolby level (`DOLBY_LEVEL`, 6 dB under full scale), so s stays near the threshold: quiet highs get the full boost, loud ones little, and loud bass leaves the band alone. A limiter on s stands for overshoot suppression. The decoder subtracts the same sidechain fed from its own output; the corner comes from past samples and the stage is affine in the current sample on each side of the limiter, so it inverts to rounding like the gain stages (same flatness test). Dolby B: one band (2.8 kHz at rest, threshold −30 dB). Dolby C: two bands (1 kHz at rest, thresholds −25 and −45 dB, up to 20 dB), spectral skewing (an 8 dB shelf cut toward 20 kHz before encoding, restored after decoding) and an anti-saturation high shelf (−6 dB, centred on 12 kHz) in the high-level stage's direct path. Mistracking moves the decoder's band: a +2 dB level error reads +2 dB below the band and about +4 dB where the band slides.
  - *NICAM* (`nicam`): J.17 pre-emphasis (an 18.75 dB shelf), 14-bit quantisation, then blocks of 32 sent as 10-bit codes shifted by the least of 0–4 bits that fits the block's peak (dropped bits discarded); the decoder shifts back and de-emphasises. Flat within 0.5 dB down to −66 dBFS with a 14-bit dithered source.
- **FM timing:** the modulator holds each sample's frequency until the next sample, so in continuous time it is centred half a sample late (9 ns at 54 MS/s). The quadrature demodulator undoes this exactly. The zero-crossing (pulse-count) demodulator measures continuous time, as an analog detector does.

### Test patterns (`mrvs-video`)
- **One definition, two generators.** Each pattern is a continuous function of time (µs from the start of active video) and of the active row. Horizontal positions are fractions of the active line and frequencies are absolute, so a 2 MHz packet is 2 MHz whether the pattern is drawn on 720 digital samples or on the analog active line.
  - `render_frame` samples a pattern on a `[DIGITAL-VIDEO]` raster (480i to 1080p).
  - `render_field` samples it into a complete `[ANALOG-VIDEO]` field, with sync and burst from the raster generator (`raster`), at N × 13.5 MHz.
  - Measurements read the same `Geometry`, so they know where every packet, pulse and step is.
- **Patterns:** SMPTE (EG 1) and EBU 75% bars; luma and chroma multiburst (525: 0.5, 1.25, 2.0, 3.0, 3.58, 4.2 MHz; 625: 0.5, 1.0, 2.0, 3.0, 4.0, 4.8 MHz); luma and chroma sweeps; pulse and bar (2T pulse, 12.5T/20T modulated pulse, bar); staircase, optionally modulated; ramp; zone plate; flat field; moving edges for comb-filter tests.
- **Band-limited by construction:** edges are sin² steps with stated rise times (2T bars: 250 ns at 525, 200 ns at 625), and packets have sin² envelopes, so nothing aliases at 13.5 MHz.
- **Ideal encoder** (`encode`): exact quadrature modulation with no filtering (Y + U·sin + V·cos, ±V on PAL, setup on NTSC-M), against the exact subcarrier phase. It is the reference that the realistic encoder (`composite`) is tested against.
- **Simplifications:**
  - Burst is present on every line that starts with normal sync, so PAL's Bruch blanking is reduced to the vertical interval.
  - 240p/288p use the field-1 vertical structure without the half line.
  - SECAM patterns are the YPbPr pattern through the SECAM encoder (`composite::Encoder`, default settings), so the subcarrier-locked content the QAM systems draw directly isn't there.
  - RF patterns are the composite pattern through the modulator at its defaults (`rf::Modulator`). HD analog test patterns aren't generated: an HD digital pattern goes through the DAC (`convert.dac`). The source modules refuse them with a pointer to the issue.
- **Modules:** `input.test_pattern` (`[DIGITAL-VIDEO]`, Y'CbCr 4:4:4 or R'G'B') and `input.analog_test_pattern` (`[ANALOG-VIDEO]` composite, S-Video, YPbPr, RGB or RF on 525/625 or 240p/288p, with embedded, sync-on-green, separate or separate H and V sync). Both have an `audio` output with a test tone (`mrvs-video/src/tone.rs`: line-up, EBU ident, GLITS, log sweep, multitone, pink and white noise, and a sync beep that fills the flash pattern's flashing units), `[DIGITAL-AUDIO]` and `[ANALOG-AUDIO]` volts (line-up 0 dBu) respectively, in blocks at the pattern's unit rate, made only when connected. Both are deterministic. A checksum test in `mrvs-video/tests/analog.rs` locks their output across platforms.

### HD analog raster (`mrvs_video::raster`)
`Raster` describes every line of a field: its sync, blanking and which picture row it carries. SD follows BT.470 and
BT.1700; HD follows SMPTE ST 274 (1080) and ST 296 (720). `write_sync` writes the sync of a field for both the test
patterns and the analog output.
- **Timing** is counted in T, one period of the HD clock (74.25 MHz, 148.5 for 1080p50/60, /1.001 for the 59.94
  family). 0H is the zero crossing of the tri-level pulse: 44 T (1080) or 40 T (720) at −300 mV, then as long at
  +300 mV. Active video starts 192 T (1080) or 260 T (720) after 0H. Edges are sin² steps about 4 T long.
- **`sync()` is signed:** +1 at the sync tip, −1 on the positive half of a tri-level pulse.
- **Vertical interval:** broad pulses are tri-level pulses whose negative part runs 132–2112 T (1080p), 260–1540 T
  (720p) or 132–1012 T in each half line (1080i), followed by the positive half.
  - 1080p and 720p: lines 1–5 are broad.
  - 1080i: lines 1–5 and 564–567 are broad in both halves, line 563 in its second half and line 568 in its first.
    These lines and line 6 also carry a midline tri-level pulse.
  - Active lines: 1080i 21–560 (even rows) and 584–1123 (odd rows), 1080p 42–1121, 720p 26–745.
- **Tri-level sync is on all three components** (ST 274 §11.7) when it is embedded; sync on green and separate sync
  work as on SD.
- **Separate H and V sync** (`SyncType::SeparateHv`, RGBHV): the H channel has a plain negative pulse at every line's
  0H, the vertical interval included, with no equalising pulses or serrations (the SD H-sync width; on HD the
  tri-level pulse's full width). The V channel has one pulse per field, from the start of the first broad half-line
  to the end of the last. Both go to the sync-tip depth.
- The timing was checked against the text of ST 274-2008 and ST 296-2001.

### Composite and S-Video encoding (`mrvs_video::composite`)
`Encoder` turns component `[ANALOG-VIDEO]` fields into composite or S-Video, or applies a link's errors to encoded ones. It
works at the input's sample rate on the same line-locked grid, so the subcarrier comes from the exact phase and the
colour field sequences hold. A2A and the DAC reuse it.
- **Encoding** (YPbPr or RGB in), line by line in parallel:
  - The picture is read from the input's active window, where there is no sync, and matrixed to U/V (BT.601); RGB
    goes through Y'PbPr first.
  - U/V (or I/Q) are low-passed by Gaussian filters (`analog_out::filter::Lowpass`); luma optionally too, and
    optionally notched at fsc. A chroma/luma delay error samples the chroma filters late or early
    (`Lowpass::fir_delayed`), so only the colour-difference envelope moves.
  - Chroma is `encode::modulate` at the exact phase plus the hue error, so on PAL a phase error shows the way the V
    switch makes it.
  - The output blanking gate, setup (a pedestal under the gate; without setup, black-to-white spans the full 100 IRE)
    and the level errors follow. `Raster::write_burst` and `Raster::write_sync_scaled` add burst and sync at their
    error levels.
- **Link errors** (composite or S-Video in): composite chroma is split out of the active window with a band-pass
  around fsc (±1.3 MHz) and rotated and scaled through its analytic signal (`mrvs_dsp::hilbert`), then put back;
  S-Video's C is rotated directly. A chroma/luma delay brings that analytic signal to baseband with the exact
  subcarrier phase, delays it there (`mrvs_dsp::resample::Interpolator`) and puts it back on the subcarrier, so the
  envelope moves and the phase against the burst (the hue) doesn't. The burst window is scaled, the video level and black level apply under the
  gate, the luma bandwidth low-passes the whole signal (Y on S-Video), and extra sync is added or taken away. With no
  errors the module passes the input on untouched.
- **Noise** is white Gaussian from the node's seeder, one generator per line and channel. Its level is set so the
  unweighted SNR in the video band (4.2 MHz on 525 lines, 5.0 on 625) is what was asked, as `measure::snr` measures it.
- **Time-base errors** stay in `timing_offsets` and are copied through, so sync, burst and chroma move together.
- **Refused:** HD, RF (it needs a receiver: `convert.a2a` or `convert.adc`), a colour system on the wrong lines (SECAM is 625-line only), I/Q on PAL or SECAM,
  changing an encoded input's system (`convert.a2a` or `convert.standards_converter`), and a sample rate below four
  times the top of the chroma band. Composite → S-Video needs the Y/C separator first (`decode::YcSplitter`).
- **Modules** (`modules::composite`): `signal.composite` and `signal.svideo`, with the presets consumer,
  broadcast_ntsc, broadcast_pal and budget. `signal.svideo` splits a composite input with `YcSplitter` (its
  `separation` parameter) before the link errors. A checksum test in `mrvs-video/tests/composite.rs` locks the encoder's
  output.
- **Hybrid systems:** PAL-60, NTSC-4.43 and NTSC-50 have no standard. Each takes its raster's burst start, its
  encoding's burst length and level, and its encoder's levels (PAL-60 PAL's, the NTSC hybrids NTSC-M's).
- **B/W** (`ColorSystem::Mono525`/`Mono625`): `Mode::Encode` with no chroma filters, so only luma, setup and sync are
  written; `Raster::write_burst` has no burst to write, and S-Video's C stays at 0 V. The luma notch and the
  chroma-band sample-rate check are skipped. On a B/W link, composite has no chroma band to split, so the chroma
  errors are skipped. The pattern generator (`generate`) makes B/W the same way.

#### SECAM (`composite::secam`)
SECAM goes through the same `Encoder` (`Mode::Secam`), line by line in parallel, from the same picture reading as QAM
(`Encoder::picture`). It follows BT.470-6 and BT.1700.
- **Line sequence:** D'R goes on lines whose `absolute_line` is even, D'B on odd ones. 625 is odd, so a frame line
  swaps colours every frame: the system's four-field sequence, with no extra state.
- **Colour differences:** D'R = −1.902 (R'−Y') and D'B = 1.505 (B'−Y'), from Pr and Pb. Each is low-passed (the chroma
  bandwidth), then given the low-frequency pre-emphasis (`mrvs_dsp::emphasis::LinearEmphasis`, 85 kHz, ×3), from zero
  state at 0H where D is 0.
- **FM:** the instantaneous frequency is f0 + deviation × Δf × D, limited to 3.900–4.756 MHz, into
  `mrvs_dsp::fm::FmModulator` over the whole line. Its phase at 0H is set per line: ½ cycle when `abs % 3 == 2`, the
  whole pattern inverted on odd fields (plus the hue error).
- **Bell:** G(f) = M0 (1 + j16F)/(1 + j1.26F), F = f/f0 − f0/f, f0 = 4.286 MHz, is the band transform of a first-order
  shelf, so it is exactly one analog second-order section, bilinear-transformed (`bell_filter`). The bilinear warp
  squeezes the band around f0; prewarping fixes f0 itself, and dividing both Qs by the mean warp stretch at 3.9 and
  4.756 MHz keeps the bell within 1% of the analog curve at 54 MHz and 2% at 27 MHz. The decoder's cloche will be the
  same section inverted (`bell_filter(q, true, fs)`). It runs over the whole line from zero state, and the result is
  keyed with a sin² gate from 5.6 µs after 0H to the end of the active line, scaled by M0 × black-to-white (2 M0 = 23%).
- **Bottles** (lines 7–15 and 320–328): D'R lines ramp from the rest frequency up to 4.756 MHz, D'B lines down to
  3.900 MHz, over 15 µs from the start of the active window, then hold to the end of the line.
- **Luma** is as on QAM, with the optional notch at 4.286 MHz. No burst and no setup; sync and noise as before.
- **Link errors:** the band split is 3.3–5.4 MHz instead of fsc ± 1.3 MHz. Chroma level and hue use the same Hilbert
  path. A chroma/luma delay delays the band-passed subcarrier itself (a fractional delay), since there is no
  continuous subcarrier phase to hold.
- A checksum test in `mrvs-video/tests/secam.rs` locks the output; its tests measure the frequencies with
  `QuadratureDemod`, the bell's amplitude per bar, the phase pattern, the line sequence and the bottles.

### Composite and S-Video decoding (`mrvs_video::decode`)
`Decoder` turns composite or S-Video `[ANALOG-VIDEO]` fields into YPbPr, the way TVs, VCRs and capture cards decoded them;
A2A and the ADC expose it. `YcSplitter` is its Y/C separator alone (composite → S-Video, Y + C = the input).
Both work on the line-locked grid at the input's sample rate and are stateful: fields go in in order (the PLLs run
across them) and the adaptive comb and Transform PAL 3D hold a few back (`latency`; `finish` drains them).
- **Chroma at baseband** (`composite::baseband`, shared with the link errors): each line's chroma band (a band-pass
  around fsc, reaching 0.5 MHz past the decoder's chroma bandwidth) and its Hilbert transform give U and V against the
  exact subcarrier, with no low-pass. With C = U·sin φ + s·V·cos φ: U = C·sin φ − H{C}·cos φ, s·V = C·cos φ + H{C}·sin φ.
- **B/W** (`Inner::Mono`): the sync separator and the porch clamp only. Luma is the whole signal (Y on S-Video), with
  the setup taken off, and Pb and Pr are zero; there is no separator, burst lock or latency. `YcSplitter` on B/W
  copies the signal to Y and leaves C silent.
- **Y/C separation** (`separate`): every separator is a weighted sum of lines' baseband chroma, and luma is the input
  minus that chroma put back on the subcarrier. On NTSC this is exactly the classic modulated comb.
  - **Notch:** luma through an LC trap pair (`TRAP_STAGGER_HZ`: fsc ± 0.3 MHz, each 2.2 MHz wide; 16 dB or more
    down across fsc ± 0.5 MHz), causal like the circuit, so it rings only after an edge; chroma the band-pass alone.
  - **1H / 2H comb:** the line with the nearest line whose subcarrier is inverted and whose V switch matches (½ ½, or
    ¼ ½ ¼ with the line after too). The distance comes from the system (`comb_distance`): 1 line on NTSC, 2 on PAL,
    PAL-M and PAL-N (the "PAL 2D comb"); PAL-60, NTSC-4.43 and NTSC-50 have none within 0.01 cycle, so they fall
    back to the notch, as multi-standard sets did.
  - **3D adaptive:** chroma from the frames before and after (¼ ½ ¼) at the nearest frame with inverted subcarrier
    (`frame_distance`: 2 fields on NTSC, 4 on PAL, PAL-M and PAL-N; none on 240p/288p or the hybrids, which fall back
    to the line comb); luma is the full-band frame average, so all of the chroma, sidebands too, cancels on a still
    picture. Motion is the 1 MHz low-passed frame difference, spread over a microsecond; the frame comb fades out
    between the threshold and twice it.
  - **Time-base errors:** a comb's delay line is fixed, so a neighbour whose timing offset differs is moved by the
    difference (`Interpolator::fractional_delay`) and its chroma turned by the subcarrier over that time. An unstable
    source leaves chroma in the comb's luma, which is why TBCs exist.
  - **Transform PAL** (`transform`, 2D and 3D), adapted from ld-decode's filters (GPL-3.0-or-later, now maintained in
    [decode-orc](https://github.com/simoninns/decode-orc); © William Andrew Steer, Simon Inns, Adam Sampson; after
    Jim Easterbrook's pyctools-pal), with the credit in the file header:
    - each line's active picture, plus a tile's width either side, is resampled to exactly 4fsc on a line-locked
      grid, so the subcarrier advances a quarter cycle per sample. A line late by τ is read τ earlier, so the tiles
      see lines where they really are, as a decoder without a TBC would. The held span has room for the picture to
      move by up to `MAX_SHIFT_US` (8 µs) either way, the tiles cover where the layer's pictures are, and each line
      gets chroma over its own active picture (at `start + τ`), so a VCR's wow doesn't cut the colour off at the
      sides (#144);
    - the samples are cut into raised-cosine tiles overlapping by half (2D: 32 samples × 16 field lines; 3D:
      16 samples × 32 frame rows × 8 fields, each field on its own rows and the others blank, as ld-decode does)
      and transformed (`mrvs_dsp::fft::TileFft`);
    - modulated chroma is symmetric about the U carrier in every axis (V sits on an alias of it), luma isn't: each
      bin between 0.5 and 1.5 fsc is kept only when its magnitude and its reflection's are within the threshold
      (0.4, compared as squares; the carrier itself is always kept);
    - the inverse transforms, overlap-added, are the chroma. It goes back to the input rate, luma is the input minus
      it, and the chroma is demodulated as for the combs (simple or delay-line PAL);
    - the reflection centre isn't fixed as in ld-decode (whose 3D one carries an author's doubt): it is computed
      from the system's subcarrier and V switch per line, row and field. PAL, PAL-M, PAL-N and their 288p/240p put
      the carrier on whole bins; the other systems don't, so 2D falls back to the 2H comb and 3D to the adaptive
      comb;
    - 3D computes a layer of tiles every four fields once its eight fields have arrived, so it holds 7 fields.
      Tile rows run in parallel and are added in order, so the output doesn't depend on the thread count;
    - one threshold for all bins: ld-decode's per-bin threshold files aren't ported.
- **Sync separation** (`sync`): the slicer low-passes the signal to 1.5 MHz and finds the leading sync edge at the
  midpoint of the line's sync tip and back porch, from half the front porch before 0H (not in the previous line's
  picture), calibrated on clean sync; the reading is that plus the line's timing offset. A second-order H-PLL
  (`mrvs_dsp::pll::TrackingLoop`, time constant in lines) follows the readings and flywheels through the vertical
  interval. What it doesn't follow becomes the output's timing offsets: a head-switch step bends the top of the next
  field (flagging), and noise gives jitter that a slower loop averages out. A vertical integrator (an RC over the
  sliced sync) finds vertical sync in each field; if it lands half a line or more from where it does on clean sync,
  the picture moves by whole lines (on clean sources it never does).
- **Burst lock** (`burst`): each line's burst is fitted at fsc over its flat part. Its phase error is the measured
  angle less the expected one, less fsc·τ (the real burst arrives τ late), and a wrapping burst PLL (noise bandwidth
  in Hz) follows it. The chroma is turned by −fsc·τ − the PLL's estimate: a wide loop follows time-base errors line by
  line, a narrow one gives hue errors. PAL ident compares the measured swing (against the PLL's reference: fsc·τ and the estimate taken out, so a
  burst whose whole phase wanders, as a colour-under deck's does, doesn't confuse it) with the decoder's V switch and flips it
  when 12 of the last 16 lines disagree (the swing is removed through the ident, not filtered by the loop). ACC scales
  chroma by nominal over the burst amplitude smoothed over 50 lines (×0.25–×4).
- **Colour killer:** a synchronous detector. The level is each line's burst in phase with the PLL's reference (its
  estimate before the line's update), amplitude·cos(residual), unbiased by noise while locked. The noise is half the
  square of the burst amplitude's change from two burst lines before (two, so PAL's alternate lines compare like
  with like). Snow moves the amplitude and the phase alike, new on every line; a phase error alone leaves the
  amplitude as it is and isn't noise: a VCR's head switch stepping the burst's phase (#145) or a colour-under deck's
  hue jitter wobbling it from line to line (#149). Both used to count, through the quadrature part's change: the
  first killed the colour for ~55 lines after some head switches, the second turned any VHS with more than about
  80 ns of jitter black and white. For noise the amplitude's change has the quadrature's variance (each is one
  component of it), so the calibration below is unchanged. Both are smoothed over 100 lines. Chroma goes off when
  the in-phase level falls below the threshold (% of nominal) or when level² / noise (the burst SNR) falls below the
  noise threshold (dB). It comes back only when both are above by the hysteresis (a ratio, applied in dB to the SNR).
  ACC keeps the plain magnitude. The burst SNR runs about 4.5 dB below the video SNR, so the 10 dB default kills
  colour below about 30 dBµV of RF, where the receiver's AGC holds the burst level and only the noise grows. Below
  the receiver's sensitivity the burst shrinks too, and the level test fires as well.
- **Demodulation:** the turned chroma is averaged with the previous line on delay-line PAL (so a phase error becomes
  cos θ of saturation; simple PAL shows Hanover bars), scaled by ACC, low-passed by Gaussian filters on U/V or I/Q,
  and matrixed to Pb/Pr. Luma is clamped on the back porch after the burst, and the setup (auto, on or off) is taken
  off.
- **Refused:** anything but composite or S-Video, HD, I/Q on PAL or SECAM, and a sample rate below four times the
  top of the chroma band (on SECAM, 5.4 MHz).
- Checksum tests in `mrvs-video/tests/decode.rs` lock the decoder's output, and Transform PAL's.

#### SECAM (`decode/secam.rs`)
`Decoder` and `YcSplitter` hold either the QAM path (separator and state) or SECAM's; both decoders finish through the
same `assemble` (vertical shift, output blanking, sync and timing offsets). SECAM has no field latency, and its
separation always resolves to the notch.
- **Front end**, per line with picture or a bottle, in parallel:
  - the chroma band is band-passed at 3.3–5.4 MHz (composite, or S-Video's C);
  - it goes through the cloche, `bell_filter(q, true, fs)`: with the encoder's Q it is the exact inverse of the bell;
  - then `QuadratureDemod` (centred at 4.328 MHz, ±0.9 MHz) gives the instantaneous frequency. Differentiating phase
    makes it a limiter that ignores constant phase: a hue error cancels, and noise near the threshold makes clicks.
- **Line identification** keeps a line switch across fields: a line is D'R when `is_dr_line(absolute_line)` differs
  from `swap`, so it toggles every line in real time. Each field, before it is decoded:
  - **Horizontal:** porches with a subcarrier (≥ 5% of nominal) and a frequency at least 40 kHz from 4.328 MHz vote D'R
    (above) or D'B (below);
  - **Vertical:** bottle lines vote the same way (near 4.756 or 3.9 MHz);
  - if most votes disagree, `swap` flips, so even the first field is right. With fewer than three bottle votes,
    vertical identification fails and there is no colour;
  - **Swapped** fixes `swap` the wrong way.
- **Killer:** the mean porch amplitude after the cloche against M0 × black-to-white, with the decoder's hysteresis.
  There is no noise test: FM limits, so a weak SECAM signal keeps its colour and shows its sparkles.
- **Colour difference:** D = (f − f0)/Δf at nominal deviation (zero before the porch window), then
  `LinearEmphasis::de` (the encoder's pre-emphasis inverted), the Gaussian chroma low-pass, and D'R/DR_PER_PR or
  D'B/DB_PER_PB. Each output line takes its own and, through the 1H delay line, the other from the line before (none on
  the first picture line).
- **Luma:** composite goes through a notch at 4.328 MHz (1.2 MHz wide); S-Video's Y is used as it is. Both are clamped
  on the porch.
- **Clipped steps:** the encoder's pre-emphasised steps between saturated colours overshoot the deviation limits and
  are clipped, as in any SECAM encoder. The de-emphasis turns what was clipped off into a tail with a 1.9 µs time
  constant, so tests measure SECAM bars from 60% to 90% across each bar.
- **Splitter:** C is the band-passed line from 5.0 µs (before the subcarrier keys on) to the line's end, with sin²
  edges, on lines with H sync. It keeps the porch for identification, and the bottles. Y = input − C.
- `mrvs-video/tests/secam_decode.rs` covers:
  - bars round trips (2°, 3%, 1% luma);
  - the clipped-step smear;
  - #15's acceptance: a 30° hue error moves SECAM's colours by under 1°, while NTSC turns and simple PAL gets Hanover
    bars;
  - sparkles: none at 30 dB, a few at 24 dB, many times more at 21 dB, and several times PAL's at the same chroma noise;
  - the 1H delay line's vertical smear;
  - identification, the killer, fire, the splitter, refusals and a checksum.

### Analog output (`mrvs_video::analog_out`)
`AnalogRenderer` turns `[DIGITAL-VIDEO]` frames into complete YPbPr or RGB `[ANALOG-VIDEO]` fields. The Analog Video Source and
the DAC use it, with the same settings (`modules::analog`).
- **Picture raster.** Frames first go through `digital::Converter` to a picture whose rows are the analog raster's
  active rows, at the raster's frame rate and scan, matrixed to BT.601 (SD) or BT.709 (HD), 4:4:4.
  - **Pure analog:** the picture is sampled on the analog grid itself, `active × m` samples wide (720 × m on SD,
    1920 or 1280 × m on HD), so column x is line sample `zero_h_to_active·m + x` and nothing is resampled again.
    The 4:3 nominal picture is the ITU 704 × m samples (52.148 µs) on SD and the whole width on HD;
    `Spec::target_picture` tells the converter where it is, and the fit (pad, crop, 14:9, stretch) works on it as in
    #9.
  - **DAC:** the picture is the DAC's width × height, with the height centred in the active rows. By default the
    source is stretched onto all of it; an explicit fit uses the physical nominal picture (52.148 µs × the dot clock
    wide, every active row high), which can be larger than the DAC's frame.
- **Filters** (`filter::Lowpass`): continuous-time low-passes set by their −3 dB frequency, Gaussian or a raised
  cosine with 15% roll-off. They are sampled as an FIR for pure analog rows, and integrated into a tabulated step
  response (4096 intervals) for the DAC. A bandwidth above a quarter of the sample rate is refused, which keeps the
  Gaussian's response at Nyquist negligible.
- **Step-synthesised DAC:** the held staircase is filtered exactly. The output at time t is Σₖ Δpₖ·S(t − tₖ), with S
  the step response and Δpₖ the step at pixel edge tₖ, so any dot clock works at any sample rate without the hold
  aliasing. The picture is centred on the nominal picture's centre, plus an offset. Non-idealities happen in the
  digital domain: codes are quantised to `bits` over black…white, a reference error scales every level, and a glitch
  impulse (the filter's impulse response, scaled by the bits toggled) is added at each code change.
- **B/W** (`AnalogSpec::monochrome`, `colour::Monochrome`): each picture-raster frame is made B/W before rendering.
  `Luma` keeps Y′ and zeroes Cb/Cr (R = G = B = Y′ on RGB). `Spectral` weights take the R′G′B′ through the inverse
  BT.709 OETF (`colour::inverse_oetf`), weight the linear light (normalised to sum to 1, so greys stay), and apply
  the OETF again (`colour::oetf`). Presets: orthochromatic (0, 0.5, 0.5) and panchromatic (0.30, 0.45, 0.25),
  approximate.
- Then each line is gated by the blanking (sin² edges), scaled to 700 mV (Y, R, G, B) or ±350 mV (Pb, Pr), and gets
  its sync. Lines are rendered in parallel with `rayon`; a checksum test in `mrvs-video/tests/analog_out.rs` locks
  the output.
- SMPTE 274M doesn't recommend an analog interface below 30 Hz frame rates (1080p23.976/25/29.97). MRVS offers them
  anyway, at the 1080p timing.

### Component signals (`mrvs_video::component`)
`ComponentLink` converts YPbPr and RGB `[ANALOG-VIDEO]` fields between forms, levels and sync types, and applies a component
link's errors. `signal.ypbpr` and `signal.rgb` are its modules.
- **Conversion** happens only when the form, the levels or the sync differ. The input's active window is read at its
  own levels (normalised as in §3), matrixed with BT.601 on SD or BT.709 on HD, written at the output's levels under
  the gate, and given fresh sync by `Raster::write_sync`. Other blanking-interval content isn't carried across.
- **Levels** (`ComponentLevels`): N10, and on 525 lines Betacam US/Japan and MII US (`Levels::betacam`,
  `Levels::mii`; Grass Valley 8950DAC and Accom component-format tables). On 625 lines and HD they are refused. The
  generator, the analog renderer, the encoder and the waveform measurement read Pb/Pr through
  `Levels::colour_difference_to_volts` and its inverse, so any of them works at any level.
- **Per channel**, on the whole channel (sync included): a gain, then the delay and low-pass in one FIR
  (`Lowpass::fir_delayed`), or a band-limited fractional delay (`Interpolator`) without a bandwidth. The whole field
  is filtered as one stream, so the filters reach across lines.
- **Cable** (`Cable`): skin-effect coax, H(s) = exp(−k√s), whose loss in dB is α·L·√f. Its step response is
  erfc(k / 2√t): a fast edge and a t^−½ tail. The FIR is designed by frequency sampling
  (`mrvs_dsp::fft::impulse_response`) with a cos² taper from 0.3 to 0.5 fs (above any allowed bandwidth), and
  advanced so that a step's 50% point stays put. The 50% point is first estimated from the continuous response,
  then corrected on the sampled kernel. The kernel reaches until its tail holds < 10⁻⁴ of the step, and at most
  one line; the rest is folded into the kernel's second half, so DC is unchanged. It acts on every channel, the sync
  channels too.
- **Noise:** white Gaussian per video channel, one generator per line and channel (`seeder.stream(ch)`).
- **Refused:** encoded inputs (→ `convert.a2a`), Betacam/MII off 525 lines, sync on green on YPbPr, and bandwidths above
  fs/4.
- A checksum test in `mrvs-video/tests/component.rs` locks the output.

### RF (`mrvs_video::rf`)
A composite signal on a vision carrier, as a transmitter or an RF modulator sent it and a TV's tuner received it.
`signal.rf` is the modulator's and the channel's module; the receiver is the front of A2A and the ADC.
- **Representation:** an RF field has the composite format with `form: Rf` and two channels, I and Q: the complex
  envelope in volts, as the r.m.s. carrier voltage at a 75 Ω input (60 dBµV of peak envelope is |I + jQ| = 1 mV),
  with the vision carrier at 0 Hz and the main sideband at positive frequencies. The sample rate holds the channel
  (at 13.5 MHz the band is ±6.75 MHz, enough for D/K's sound at 6.5 MHz). `levels` keep the composite levels.
- **Systems** (`RfSystem`, ITU-R BT.1701-1 Table 1, the middle of each range):

  | | M | N | B | G | I | D/K | L |
  |---|---|---|---|---|---|---|---|
  | Lines | 525 | 625 | 625 | 625 | 625 | 625 | 625 |
  | Channel (MHz) | 6 | 6 | 7 | 8 | 8 | 8 | 8 |
  | Main / vestigial sideband (MHz) | 4.2 / 0.75 | 4.2 / 0.75 | 5 / 0.75 | 5 / 0.75 | 5.5 / 1.25 | 6 / 0.75 | 6 / 1.25 |
  | Sound carrier (MHz) | +4.5 | +4.5 | +5.5 | +5.5 | +5.9996 | +6.5 | +6.5 |
  | Vision/sound power | 10/1 | 10/1 | 20/1 | 20/1 | 20/1 | 10/1 | 10/1 |
  | Sync / blanking / peak white (%) | 100 / 75 / 12.5 | 100 / 75 / 12.5 | 100 / 75 / 12.5 | 100 / 75 / 12.5 | 100 / 76 / 20 | 100 / 75 / 12.5 | 5 / 30 / 100 |

  The sound ratios are the weaker end of each range (I's 20/1 is the UK's since NICAM); L's 5% sync is the residual
  carrier of note 8. `auto`: M on 525 lines, N for PAL-N, D/K for SECAM, G for PAL, the 625-line hybrids and B/W 625.
- **Modulator:** the levels map to carrier amplitude along two straight lines, sync tip to blanking and blanking to
  peak white (one line on M and I), cut off at zero carrier. The double-sideband envelope goes through the
  transmitter's sideband filter, flat from the vestige to the main sideband with raised-cosine edges (to nothing
  0.5 MHz past the vestige, which meets BT.1701's 20 dB at −1.25 MHz, and 0.25 MHz past the main sideband). The
  sound carrier is added with a continuous phase (cycles per line from the absolute line), and the whole scaled to
  the strength. S-Video is summed first.
  - **Video stage** (a cheap modulator's): before the level map, a real filter with gain g and group delay τ in a
    band around the subcarrier (flat ±1 MHz, raised-cosine edges 0.6 MHz wide; SECAM's centre is 4.25 MHz):
    H(f) = (1 + (g − 1)·w(|f|))·e^{−j2π·τ·sgn f·∫₀^|f| w}, so burst and chroma share the phase and the hue holds.
    Then the video gain, about blanking; past peak white the carrier is clamped at zero.
  - **Sound modulation**, each line's value interpolated linearly to the next (the FM phase integrates from the
    field's start, a restart hidden in vertical sync): noise, a Gaussian per line from the seeder (stream 0x534E)
    scaled by √1.5 so its r.m.s. after the interpolation is the setting × dev/3; and buzz, the line's mean level /
    white × the setting × dev. Peak deviation: ±25 kHz on M and N, ±50 kHz on the others; on L it is AM depth.
- **Channel** (`Channel`), each field on its own, in the order the signal travels:
  1. **Echoes:** z + Σ a·e^{jφ}·z(t − d), the delay rounded to a sample and wrapped within the field (the first
     line's echo comes from the field's end, in blanking), so a field doesn't depend on the fields before it.
  2. **The interferer** (the second input, paired by order): band-limited by a `ComplexFir` to what stays inside
     ±fs/2 once moved, then moved by the offset (± a channel for the neighbours) with a continuous phase over
     absolute samples, its timing shifted (wrapped). A neighbour's carrier beyond the sampled band is left out.
  3. **Impulses:** complex Gaussian peaks (r.m.s. the level) at Poisson times, raised-cosine bumps, one generator
     per line; an appliance's only within 1 ms of the mains peaks (50 Hz on 625 lines, 60 on 525, over absolute
     time), at the same mean rate.
  4. **Level change.**
- **Receiver**, field by field in order:
  1. **Noise:** complex white Gaussian, N0 = k·T0·F·75 Ω (T0 = 290 K, F the noise figure), so σ² = N0·fs/2 per I
     and Q sample; one generator per line from the node's seeder (its stream 0x5246).
  2. **Front end:** a Rapp limiter on |z| (smoothness 2), saturating at the overload level, phase kept: sync tips
     compress, and intermodulation (the sound carrier with the chroma, a strong neighbour) appears.
  3. **IF:** a Nyquist slope rising linearly through ½ at the carrier over ±0.75 MHz, flat, a raised-cosine edge
     0.6 MHz wide centred 0.2 MHz below the main sideband's width (so the skirt is well down at the sound carrier, as
     real IFs' were), and a Gaussian sound trap (σ 150 kHz, 40 dB). Outside the channel (below the slope, and from
     0.5 MHz past the sound carrier) it never drops below the selectivity (50 dB), which lets neighbours in. Fine
     tuning Δ shifts it: H(f − Δ). With the carrier PLL following the carrier, that is the same as shifting the
     signal through a fixed IF and back.
  4. **Detector:** synchronous (the carrier's phase is each line's mean, which the sidebands' quadrature part has
     none of, followed by a 4-line loop; then the in-phase part), or the envelope |z|.
  5. **AGC:** each line's mean over 0.5–1.8 µs from 0H (inside every pulse, equalising ones too), followed with a
     time constant (20 ms), starting from the first field's mean. The gain brings the sync tip back to the system's
     sync level (on L the 5% residual carrier), down to a floor: the tip of a signal at the sensitivity (−20 dBµV;
     the strength × the system's sync level × the Nyquist slope's ½). Below the floor the gain stops at its maximum
     and the shortfall is the level over the floor (#116).
  6. **Composite:** the inverse level map, at the input's composite levels, scaled around blanking by the shortfall:
     `LevelMap::volts_at(a, s)` is s · v(a / s), so sync, picture and burst come out dB for dB down with no DC shift
     (a set's clamped video stage), and the noise with them. At s = 1 it is the inverse map itself, so a signal above
     the sensitivity comes out bit for bit as before. Sync is as received.
- **Filters** are `mrvs_dsp::cfir::ComplexFir`, designed by frequency sampling (a complex inverse FFT of the
  response, Kaiser-windowed) with 40 µs of taps, run over the whole field as one stream.
- **Expected SNR** (`Receiver::expected_snr_db`), as `measure::snr` reads it (black to white over the noise to the
  main sideband's width B): the signal is the strength × |H(−Δ)| × the black-to-white depth of the level map; the
  noise is N0/2 · ∫₀ᴮ |H(f)|² + |H(−f)|² df, the in-phase part of the IF's noise. #16's acceptance tests the
  measured SNR against it from 30 to 70 dBµV (within ±2 dB; it agrees to 0.1), and the chroma against
  |H(fsc − Δ)| / 2|H(−Δ)| across −600…+300 kHz of fine tuning (within ±1 dB; it agrees to 0.2).
- **Refused:** component inputs to the modulator (encode first), a system with the other line count, and a sound
  carrier above half the sample rate; more than four echoes; an interferer that isn't RF with the wanted signal's
  lines and sample rate. Checksum tests in `mrvs-video/tests/rf.rs` and `rf_channel.rs` lock the output.
- **`signal.rf`** has an `interferer` input only with interference on (ports come from the instance). Wanted and
  interferer fields pair up in order; wanted fields left over at the end go out without one. The optional `audio`
  input comes last, so the other ports keep their indices.
- **Sound** (`rf::sound`, #102). The programme travels inside the RF field: no wire runs from the modulator to the
  receiver, so the channel's ghosts, stations and impulses and the receiver's noise and overload reach it.
  - `SoundModulator` (in order, a block at a time): mono, a 15 kHz low-pass (`FirStream`), FM pre-emphasis at the
    audio rate (`eq::fm_pre`; none on L), normalised to 1 at the permitted maximum (+9 dBu peak) through a soft
    limiter to 1.1, then `RateConverter::starting_at` to the field's rate on absolute positions: audio sample n is
    at n / fa, field sample a at a / fs, so ranged runs and the 262/263-line fields line up without block
    arithmetic. The low-pass's delay is made up by telling the converter its input starts that many samples
    earlier. A field is ready once the converter has passed its end (the next block's audio, or `finish`).
    `Modulator::process_with_sound` adds it per sample to the carrier's line-interpolated noise and buzz; the FM
    phase carries across fields (the no-audio path still restarts it each field, bit for bit as before).
  - `SoundReceiver` (inside `Receiver`, when `ReceiverSpec::sound` asks for it) takes the I/Q after the noise and
    overload. Intercarrier: a second IF (`ComplexFir`, the vision IF without its trap and with the sound on a
    −20 dB shelf, streamed over a field's worth of history so field edges don't click), its envelope, then the
    channel. Quasi-split: the channel, times the conjugate of the vision carrier decimated through a ±50 kHz
    low-pass and limited. L: the channel tuned with the set, then the envelope over a 0.2 s carrier level. The
    channel (`Decimator`) mixes by an oscillator kept on lines (as the modulator places its carrier), filters
    (100 dB Kaiser: everything past it folds into the sound, the vision carrier 20 dB above it included) and keeps
    the outputs at absolute multiples of D = round(fs / 500 kHz). The discriminator is arg(x[n]·x*[n−1]). Then
    `RateConverter` to the audio rate, the 15 kHz low-pass and `eq::fm_de`. Delays: the filters' and the
    discriminator's half sample, ahead of the converter, rounded to channel samples and given to the converter as
    a later start; the low-pass's dropped from the output. The discriminator is muted while the filters first
    fill, and at the end silence goes in after it (zeros into the RF filters would ring into clicks). Blocks go
    out a block per field once their audio is complete. A field that doesn't follow the last restarts the chain.
  - `Receiver::expected_sound_snr_db`: 3·Δf²·C / (2·N₀·∫₀ᴮ f²|D(f)|² df), C the sound carrier's power at the input
    and N₀ the noise figure's density; the IF's shelf scales both, so it drops out. `tests/rf_sound.rs` holds it
    to ±2 dB from 20 to 50 dBµV (quasi-split; intercarrier is buzz-limited), with the level, response, THD, buzz,
    L's AM, A/V alignment and a ranged run.
  - Stereo (`Multiplex`: BTSC, EIAJ, A2). The modulator runs one leg per channel (M, and S, R or the second
    language), each with its own low-pass, emphasis or dbx-TV (`Shaping`, the compander seeing levels with 1 at the
    permitted maximum) and converter; `take` builds the field's modulation at the field's rate, pilots and
    subcarriers from `Oscillator`s at multiples of fH (exact on lines, so ranged runs line up). EIAJ's subcarrier
    deviation and A2's second carrier's FM phase carry across fields. `Programme::second` is A2's second carrier,
    added by `Modulator` 15.5 fH up and 7 dB down. The receiver's decoder works on the discriminator's output
    decimated again (≈ 3× to ≈ 167 kHz, passing 62 kHz); each leg then has its own converter, low-pass and
    de-emphasis or dbx decoder, with the extra delays added to the lead. A pending field carries what the
    multiplex signalled when it came in (`Received`), and the block is matrixed with that. The mono decoder keeps
    the part-1 chain bit for bit. `tests/rf_sound.rs` checks separation (25 dB at least), dual sound and both kinds
    of compatibility.
  - NICAM (`rf/nicam.rs`, `Multiplex::Nicam`). The FM (AM) carrier runs the mono chain on (L+R)/2 or the first
    language; `NicamTx` low-passes both channels (15 → 16 kHz), converts them to 32 kHz (the low-pass's delay made
    up, its tail flushed at the end) and builds a frame per millisecond of stream time (frame f holds 32 kHz
    samples 32f..32f+32 and goes out in symbols 364f..364f+364, so nothing needs undoing at the far end), its
    symbols queued with the DQPSK phase running on. `take` sums the queued symbols' root-raised-cosine pulses
    (tabulated at 16 steps a field sample, ±5 symbols) over the field and puts them on the carrier with an
    exact-on-lines `Oscillator`; `Programme::nicam` carries the I and Q, which `Modulator` adds 20 dB under peak
    vision. Symbol n sits at field sample n·fs/364 000 in exact integers (`SymbolClock`), so ranged runs line up.
    `NicamRx` buffers the mixed-down carrier, takes each symbol's matched-filter output once its window is in
    (the intercarrier envelope's filter delay, `lag`, added), detects it against the last, collects whole frames
    from the first symbol that has one before it, descrambles, deinterleaves, takes the scale factors by majority,
    conceals parity failures and expands and de-emphasises. Its 32 kHz output goes to two more `RxLeg`s (a
    converter to the audio rate, the 15 kHz low-pass, no shaping), aligned to the same audio sample index as the
    FM leg. Each pending field carries `received()`: NICAM's mode while it plays, mono (the FM leg) when it has
    fallen back. `finish` pushes the intercarrier filter's tail and pads the buffer with silence for the last
    symbols. `tests/rf_sound.rs` checks levels, separation (better than 100 dB), THD, dual sound, the click rate
    rising near threshold, the fallback, a set with no NICAM carrier and a ranged run; `rf::nicam`'s unit tests
    check the pulses, the scrambler, the interleaver, frame coding with a concealed error and the bare modem.

### TBC (`mrvs_video::tbc`)
`utility.tbc` is its module. Fields go in in order (the reference loop and the frame store are state); one field in
gives one field out.
- **Measurement:** each line with H sync is read by the decoder's slicer (`decode::sync::SyncSlicer`, shared): its
  edge, less a clean edge's, plus the line's offset, so noise on the sync is measurement noise. A line whose sync is
  less than half as deep as it should be has no reading. A full TBC on a QAM system refines it by the burst
  (`decode::burst::fit_burst`): the real burst lags by fsc·τ less what the samples show, which gives the timing modulo
  a subcarrier cycle; the sync reading picks the cycle. Lines without a reading take their neighbours' (linear between
  readings).
- **Direct or heterodyne** (`TbcSpec::burst`, #146): the burst only gives the timing when it arrives with its line. A
  colour-under deck re-modulates its chroma onto a crystal-stable subcarrier, so its burst's deviation from nominal
  on the line's samples is fsc·τ, and timing from it would snap each line to the nearest whole cycle (a jagged
  picture with the colour intact). *Auto* takes a field as direct when its lines' burst deviations are under 0.06
  turn r.m.s., heterodyne over 0.12, else as the field before. On a heterodyne field the lines are timed from sync
  alone (both modes) and the **colour corrector** turns each moved line's chroma by −fsc·c (composite: the chroma
  band-passed out, ±1.5 MHz, and turned with its Hilbert transform; S-Video: the C channel), so it stays steady on
  the corrected timing as it was on the deck's crystal, as a heterodyne TBC's colour processor does.
- **Correction** c: a line TBC's is the reading less a `TrackingLoop` over the readings (time constant 100 lines), a
  full TBC's the reading itself, both clamped to the window. The output offset is τ − c.
- **Velocity compensation off:** the change of correction to the next line, Δ, is left in the samples as a ramp
  (`Interpolator::warp`: sample i reads i − Δ·i/spl), a hue shift of fsc·Δ·360° at the line's end. The representation
  has no timing change within a line otherwise, so this is where velocity errors appear.
- **Sync loss:** fewer than half the H-sync lines read. With the frame store (full TBC) the output is the stored field
  at the same place in the colour sequence (the fewest fields after which the subcarrier phase, the parity and PAL's
  V switch repeat: 4 on NTSC, 8 on PAL, PAL-M and PAL-N, 2 otherwise), re-indexed, with no offsets; or black with sync
  and burst. Without it the field is corrected as far as its readings go.
- **DOC:** each span plus 0.2 µs either side is copied from the output's line d back (d forward at the top), so a long
  dropout recirculates. d and the chroma come from the cycles per line: the nearest d in {1, 2} (even on PAL) where
  d·cycles is a whole or half number of cycles (within 0.01); half inverts the chroma (S-Video: C; composite: the
  band fsc ± 1.3 MHz, by `Fir::bandpass`). NTSC is 1H inverted; PAL, PAL-M and PAL-N 2H inverted (PAL's 2H is 1.15°
  off a half cycle, the 25 Hz offset, which each recirculation adds); SECAM 2H; component and B/W 1H; the hybrids 1H as is.
- **Sync regeneration:** a clean raster's samples replace the input's on equalising and broad half-lines, and on
  H-sync lines from 0H to 0.2 µs before the picture less the burst (SECAM: the sync plus 0.5 µs, keeping the porch's
  rest frequency), and the front porch from 0.2 µs after the picture.
- **Quantisation:** codes on SMPTE 244M's 525-line scale (sync tip 4, blanking 60, white 200) or EBU Tech 3280's
  625-line one (1, 64, 211), ×4 at 10 bits, clamped to 1–254 (4–1019). Other forms keep the step and the sync tip's
  code; Pb, Pr and C are centred on 128 (512).
- **Refused:** RF, HD and separate H and V sync. `mrvs-video/tests/tbc.rs` holds the acceptance (under 5 ns r.m.s.
  left of VHS-like errors in full mode) and a checksum.

### Converters (`mrvs_video::modules::{a2a, adc, dac, analog_standards}`, `mrvs_video::adc`)
Modules in `Category::Converter` (ids `convert.*`) change the signal type or form without adding errors.
- **A2A** (`convert.a2a`) wires the engines together by the input's and output's forms:

  | input → output | path |
  |---|---|
  | component → component | `ComponentLink` |
  | component → encoded | `Encoder` |
  | composite → S-Video | `YcSplitter`, then the encoder's link (which passes through) |
  | S-Video → composite, or the same form and system | the encoder's link |
  | encoded → component | `Decoder`, then `ComponentLink` |
  | encoded → another system on the same lines | `Decoder`, then `Encoder` |
  | RF → anything | `rf::Receiver`, then as from composite |

  A stateful front (splitter, decoder, or the receiver and the front after it) feeds a stateless stage. Fields come out in order with their own indices,
  and the held ones are drained in `finish`. A stage that changes nothing passes the unit on shared.
- **DAC** (`convert.dac`): `AnalogRenderer`, then the `Encoder` for composite and S-Video (rendering YPbPr with sync
  on Y). An `auto` raster is chosen from the input's size and rate in `configure`. One frame in gives its fields out.
- **ADC** (`convert.adc`): A2A's front (the `Receiver` for RF, the `Decoder` for composite and S-Video), a convert-only `ComponentLink` to
  N10 YPbPr with sync on Y when the signal isn't that already, then `adc::Adc`:
  - **Grid:** line-locked, centred on the BT.601 window (720 samples from `zero_h_to_active` at 13.5 MHz). Sample k
    is read at `t·fs_in − δ`, δ being the line's timing offset (`Line::from_field`'s convention), so a decoder's
    H-PLL error shows as it would on a capture.
  - **Anti-alias:** `Interpolator::sample_at_bw` at `min(1, fs/fs_in · (2 − s))` of the input's Nyquist frequency;
    off, `sample_at`, which leaves the ADC's band unfiltered.
  - **Clamp and AGC:** each picture line's back porch (from half to 15% of it before the picture) is pulled to
    blanking; other lines take the field's mean. AGC: nominal sync depth over the field's mean measured depth (the
    positive half of the tri-level pulse on HD).
  - **Frames:** rows come from `Raster::active` (480 on 525 are rows 4–483, still bottom field first); a full raster
    puts line n of a field on row 2n + its parity, with the height rounded up to even (526 on 525). Fields pair by
    `field_index − field_in_frame`; a frame missing a field goes out when the next starts (or at `finish`) with that
    field black. Values are rounded through the integer codes at 8 or 10 bits, limited range.
  - **PAR:** BT.601's (10/11, 12/11; halved on 240p/288p) × 13.5 MHz / fs, so 4fsc NTSC is 6/7; HD is 1/1.
    `adc::clock_mhz` recovers the clock from a frame's format, and `adc::geometry` gives the test harness its
    geometry.
- **Analog Standards Converter** (`convert.standards_converter`, `modules::analog_standards`) picks its path in
  `configure`. The target system is `system`, or for auto the usual one on the other lines.
  - **Target on the input's lines:** a transcode. It runs an `a2a::A2a` with the encoder's system set to the target,
    so the path, field indices and playback data are exactly A2A's.
  - **Another line standard** (SD 525 ↔ 625 only): `adc::Digitiser`, then `StandardsConverter`, then
    `AnalogRenderer`, then `a2a::Stage`. `adc::Digitiser` is the ADC module's path: receiver, decoder, N10 link and
    `Adc` at 13.5 MHz, active width, 480 rows, with `store_bits` as its quantisation. The `StandardsConverter` targets
    `Hz50` or `Hz59_94` from the target's lines, with `method`, `vertical` and `search_range` shared with
    `utility.standards_converter` through `standards::method_params`. `AnalogRenderer` is pure analog,
    `AnalogSpec::new` at ×4, YPbPr with sync on Y, and luma-only for a B/W target. `a2a::Stage` is the `Encoder` in
    the target system, or a `ComponentLink` with the output's levels and sync.
  - **Conversion behaviour:** the renderer numbers fields from 0, so the subcarrier sequences restart cleanly at the
    target rate. Nothing calls `copy_playback_from` across line counts: timing offsets and dropouts end at the store.
    `finish` drains the chain in order: the digitiser's held fields, the converter, then the renderer.
  - **Optical method:** `method = optical` runs a `FieldBlend` `StandardsConverter`, then `digital::optical::Optical`,
    between the converter and the renderer. `Optical` is built with the output format and the source's field rate,
    and works field by field in time order, on every plane (Y' is 0 at black and chroma is centred on 0, so gains
    and black borders apply alike):
    1. **Geometry:** `src = c + d·(1 + k·r²)/(1 + k·q)`. Here r² is 1 at the corners (aspect-correct) and
       q = a²/(a² + 1) is the side midpoints' r², so those stay put. `k = g/(1 − (1 + g)·q)` moves the corners by
       `geometry`. Sampling is bilinear within the field's own rows, with black outside.
    2. **Softness:** a separable Gaussian, σ from the −3 dB bandwidth at BT.601's 13.5 MHz across. It is the same
       size on the picture down (σ_rows = σ_x · aspect · rows / width), within the field.
    3. **Flicker:** row y of output field n is read at `t_c = (n + 1 + v)·T_out` (v = row/height). The monitor
       refreshed it at `k·T_in + v·T_in` with phosphor decay τ. The stored light over `(t_c − T_out, t_c]` is
       integrated exactly (`stored_light`: the periodic exponential, piecewise) and divided by its mean
       `T_out·τ/T_in` to give `g`. The gain is `1 + flicker·(g − 1)`. With τ = 10 ms, g runs 0.81–1.13.
    4. **Lag:** `(1 − lag)·field + lag·previous field` (after its lag), the previous field moved onto this field's
       rows by averaging the two neighbouring rows.
  - **Tests:** `mrvs-video/tests/analog_standards.rs` holds the acceptance and two checksums
    (`deterministic_checksum` for field blend and `optical_checksum`). They cover:
    - PAL → NTSC-M end to end with the bars' vectors;
    - field blend's ghosts against MC on moving edges;
    - PAL → SECAM → PAL keeping every field while losing chroma on the multiburst;
    - the optical beat (field brightness pulsing at about 10 Hz, with a bar edge in some fields), lag, softness
      (multiburst) and geometry (dark corners, a fixed middle);
    - `digital::optical`'s own unit tests: identity with everything off, the gain's mean of 1, and the barrel.
- **Settings shared between modules** live in `modules::settings`: the parameter-spec helpers, the encoder's
  settings (`signal.composite`, `signal.svideo`, A2A, the DAC), the Y/C separation choice, the decoder's and the
  receiver's settings and period presets (A2A and the ADC) and the RF systems (also `signal.rf`). `modules::analog` holds the analog output settings (raster to rate conversion), public so that
  `input.analog_video` in mrvs-io uses the same ones as the DAC.

### Digital conversion (`mrvs_video::digital`)
`Converter` turns a stream of `[DIGITAL-VIDEO]` frames into another raster, rate, scan, colour model, subsampling and
colorimetry. The Digital Video Source uses it, and the utility modules, the Video File Output and the digital
formats will reuse its parts. `Spec::keep(format)` is the identity, and a converter whose target differs only in
labels passes the samples through untouched.

- **Order:** each source frame is upsampled to 4:4:4 (`chroma::Upsampler`) and matrixed to the target colour model
  and colorimetry (`matrix`). Each output frame is then assembled from source pictures (`temporal`), scaled onto its
  rows (`scale`) and decimated to the target subsampling (`chroma::Decimator`). Working at 4:4:4 means chroma is
  filtered once on the way in and once on the way out, never between steps.
- **Pictures and parts** (`temporal::Timing`): the source is a sequence of pictures (frames, or fields at their own
  times for interlaced material); each output frame has one part (progressive) or two field parts in temporal order.
  A part takes the source picture covering the midpoint of its display interval, all in exact `Rational` time, so
  there is no drift and 23.976p → 29.97i per field gives the 2:3 cadence (AABBBCCDDD fields).
  - `DropDup` (default) repeats or drops whole frames: an interlaced source keeps its own two fields, and a
    progressive one fills both fields from the same instant. Interlaced → progressive weaves.
  - `Blend` mixes the two neighbouring pictures in proportion to time, as field-blending standards converters did.
  - `PerField` picks a picture per output field (pulldown, and field-accurate motion from interlaced sources);
    interlaced → progressive bobs.
  - `FieldBlend` mixes the two source pictures (fields of interlaced material) either side of each output field's
    time, in proportion; a neighbour of the other parity is interpolated onto the output's rows like any field.
    It is the standards converter's field blend, not offered by the sources.
- **Scaling** (`kernel`, `scale`): separable weight tables for nearest, bilinear, bicubic (Catmull-Rom) and
  Lanczos (a = 3, exactly one tap at whole-sample positions). When downscaling, the kernel widens by the scale
  factor, so it filters what the new raster can't hold. Edges fold.
  A field is scaled as a field: source and target rows can be all rows or one parity, so a field lands on the
  other parity's rows when the field order changes (1080i TFF → 576i BFF). Rows run in parallel with `rayon` in a
  fixed summation order, so output is the same on every machine (a checksum test in `convert.rs` locks it).
- **Anti-flicker:** when progressive pictures are cut into fields, the vertical weights are mixed with
  [s/4, 1 − s/2, s/4] (s = 0–1, default 0.5), the vertical lowpass interlaced cameras and character generators
  applied to stop one-line detail twittering at the field rate.
- **Chroma** (`chroma`): decimation uses Kaiser-windowed sinc lowpasses (60 dB, −6 dB at the subsampled Nyquist
  frequency, ±20% transition), so the passband is flat to 0.8 × Nyquist; tests measure this on the chroma
  multiburst. Filters follow the siting (co-sited or centred), and vertical subsampling of interlaced material
  works per field with MPEG-2's ¼/¾ offsets. DV 625's 4:2:0 is line-sequential (IEC 61834-2): per field, Cb is
  sampled on the first line of each pair and Cr on the second, so the two planes are filtered one field line apart.
- **Colorimetry** (`matrix`): BT.601 ↔ BT.709 is a change of Y'CbCr matrix only, without a primaries conversion, as
  broadcast up/down converters did.
- **Aspect** (`aspect`): `place` works out the source rectangle and where it lands for pad, crop (with pan), 14:9 and
  stretch. Under the ITU convention a 720-sample SD line holds a 704-sample picture at x = 8; the source's full width
  is placed on that scale, so a source that covers the margins keeps them. The MPEG convention spreads the picture
  over all 720 samples. HD is square-pixel.
- **Crop and pad** (`crop`): `CropPad` copies a rectangle of each plane into a black frame, the offsets divided by
  the chroma factors, so it is exact. `alignment` gives the steps (the chroma factor across; down, the vertical
  factor, twice it on interlaced 4:2:0/4:1:0, and 1 on interlaced formats without vertical subsampling, where an
  odd shift flips the field order label).
- **Utility modules** (`modules::{crop, resize}`): `utility.crop_pad` resolves its centre-cut and pillarbox shapes
  from the input's display aspect (`aspect_of`, ITU) in `configure`. `utility.resize` is a `Converter` with
  `Fit::Stretch` under the MPEG convention (the whole frame onto the whole frame) at the same rate and scan; with
  field-aware scaling off it relabels frames as progressive on the way in and back on the way out. Both pass
  frames through shared when they change nothing.
- **Standards conversion** (`standards`, `motion`): `StandardsConverter` works out the output format (`output_format`:
  the other family's rate, 576 ↔ 480 lines on SD with the PAR scaled by the line ratio, BT.601-625 ↔ 525, 480i
  BFF and 576i TFF) and runs one of two engines:
  - drop/repeat and field blend are a `Converter` (`RateMode::PerField` or `FieldBlend`) stretching the whole
    frame onto the whole frame, with the vertical kernel (horizontally it is an identity, since the width stays);
  - motion compensation keeps 4:4:4 source frames, bobs each field to a whole picture on the source's lines
    (`Scaler`, field rows → all rows), interpolates the two pictures of each `FieldBlend` part at its weight, moves
    the result onto the output's rows and decimates the chroma. Bobbed pictures and the last vector field are
    reused by the next output field.
  - `motion::estimate`: forward vectors for 8×8 blocks of plane 0 by SAD block matching, with a bias of 5·10⁻⁴ per
    pixel per pixel of length towards short vectors (flat areas stay still): a full search at half resolution
    (±R/2 across, ±R/4 down), then at full resolution the best of zero and the parent's and its four neighbours'
    vectors, refined ±2 pixels and then to half a pixel (bilinear), and a 3×3 median per component.
  - `motion::interpolate` at α: each output block picks, from zero and the 3×3 forward vectors around it, the one
    along which `A(q − αv)` and `B(q + (1 − α)v)` agree best. Each pixel mixes the predictions of the four nearest
    blocks' vectors, weighted bilinearly by distance and by 1/(0.02 + |A − B|) at that pixel, so at an object's
    edge the vector that fits wins. A block whose mean difference is above 0.03 falls back towards the plain mix,
    fully at 0.08 (a cut, uncovered background, motion beyond the range).
  - `mrvs-video/tests/standards.rs` holds the acceptance (a textured bar moving 6 pixels per field: the blend
    leaves a band of half-and-half samples at both edges, under 25 dB against the picture at that time; MC leaves
    none, over 30 dB, its edge within half a pixel) and a checksum.

### Colour-under tape engine (`mrvs_tape::colour_under`)
One engine records and plays back every colour-under format; a format is a `ColourUnderFormat` (data only: carriers,
filters, emphasis, colour-under frequency, phase scheme and comb, heads, writing speed, speeds with track width,
crosstalk overlap and CNR). `ColourUnder` takes S-Video with embedded sync, one field at a time and in order: each
field is one track, recorded by head `field_index % 2`, and the previous field's recorded RF is the neighbouring track.
- **Rate:** the RF runs at 4 × 13.5 MHz (54 MS/s, or the input's rate if higher), line-locked; Y and C are resampled
  to it per field and back after playback.
- **Record, luma:** low-pass (`luma_lowpass`: a 4th-order Butterworth LC ladder, −3 dB at the format's frequency so
  record and playback together are −6 dB there; causal, so edges ring only after themselves), an AGC that brings the sync depth to nominal over the field's H-sync lines, deviation
  units (0 at the sync tip, 1 at white), the detail enhancer where the format has one, level-dependent pre-emphasis
  (`emphasis::NonLinearEmphasis`), white and dark clips, FM (`fm::FmModulator`) and a high-pass that clears the
  colour-under band. The high-pass takes most of the lower sideband of fine detail, which is what sets the luma
  response: there is no separate "sharpness" filter.
- **Detail enhancer** (`LumaFm::detail`, VHS HQ's): the luma above a split (1 MHz) boosted by
  gain/(1 + (envelope/knee)²), the envelope with instant attack and a short release, so small detail gains up to
  4 dB and large edges almost nothing.
- **Level-dependent emphasis:** a shelf (1 + sτ)/(1 + sτ/G) whose amount follows a curve of the envelope of the
  high frequencies it adds (instant attack, exponential release), so small detail gets the full boost and large edges
  less. De-emphasis solves each sample for the input whose emphasis gives it (bisection), with the envelope taken from
  its own output, so the pair is an exact inverse (>100 dB) and only the FM channel's noise and band limits remain.
- **Record, chroma:** mixed to U/V against the exact subcarrier phase and low-passed (the chroma bandwidth), its burst
  brought to nominal (ACC), turned back by the record APC, turned by the phase scheme, then put on the colour-under
  carrier with an exact phase:
  (p/q)·(absolute line + i/spl) cycles from integers, no free-running oscillator. The scheme counts lines along the
  track (the field's line index) as the deck's counter does from the head switch.
- **Record APC:** the down-conversion follows the input's burst *in absolute time*: each line's burst deviation less
  fsc·τ (its timing offset), averaged over pairs of lines (PAL's swing) and followed by a one-pole loop of 20 lines;
  the chroma is turned back by fsc·τ plus that reference. Another deck's output (crystal chroma under a jittering
  sync) is steady in absolute time and records exactly, so copies keep their colour; a direct-colour source with
  time-base errors keeps the part the loop doesn't follow in its recording.
- **SECAM** (`ChromaUnder::secam`, MESECAM): the SECAM band (3.8–4.85 MHz) mixed against a fixed oscillator with an
  exact phase (VHS: PAL's subcarrier plus 40⅛ fH, 5 060 571.875 Hz, as cycles per line from integers) and band-passed
  to the difference, inverted on the tape at about 0.3–1.16 MHz, at a fixed level (M0 to 0.1 of the FM carrier). On
  playback the band is mixed back up against the same oscillator at each sample's actual time and band-passed to the
  SECAM band. No phase scheme, comb, CNR or APC: FM chroma doesn't hang on its phase, and the neighbour's crosstalk
  isn't cancelled (it shows, worse at LP). France's divide-by-4 SECAM-VHS isn't modelled.
- **Phase schemes:** `Shift90` (VHS NTSC: one head's tracks +90° a line, the other's −90°; the neighbour's crosstalk
  turns 180° a line after the playing head's rotation is undone, and a 1H comb cancels it), `Lag90` (VHS PAL,
  US 4,881,134: one head's tracks lag 90° a line, the other's as recorded; with 40⅛ fH the crosstalk turns 180° every
  two lines, and a 2H comb cancels it), `Invert` ("PI": NTSC Video8, Hi8 and Betamax: one head's tracks
  inverted on every other line, so the crosstalk alternates line by line and a 1H comb cancels it) and `None`.
- **Tape and heads** (shared with the direct-FM engine in `mrvs_tape::track`: `HeadModel`, `Speed`, the channel,
  `Condition` and the impairments, the AGC and the playback equaliser): one FIR (`Fir::from_response`) for the gap loss sinc(g·f/v) times the spacing loss
  e^(−2π·d·f/v); the neighbour's RF through the same plus the azimuth loss sinc(w·tan 2θ·f/v) of the overlap w, at
  the overlap's fraction of the track; white Gaussian noise at the speed's CNR (in 1 MHz, carrier r.m.s. 1/√2),
  seeded per field and line (stream `TN`). Narrower tracks lose 10·log10 of the width in CNR; FM gives the noise its
  triangular spectrum after demodulation.
- **Playback:** an equaliser undoes the nominal head loss up to its largest boost, rolling off above the format's
  `LumaFm::eq_top_hz` (raised cosine to 1.5×). Luma: high-pass, `QuadratureDemod` (keeping the carrier centre ±
  `LumaFm::demod_half_band_hz`), low-pass, de-emphasis, volts.
- **Sub-emphasis** (`LumaFm::sub_emphasis`, S-VHS's): a linear shelf (`emphasis::LinearEmphasis`) after the
  level-dependent pre-emphasis on record and its exact inverse before the de-emphasis on playback. Chroma: mixed down against the colour-under phase, low-passed, the
  playing head's rotation undone and PAL's V switch taken out, the comb (each line averaged with the one 1 or 2 before
  it on the track; this halves vertical chroma resolution, as on the decks), the CNR if set (`DeckSettings::cnr`,
  VHS HQ's: each line less half its difference from the line before, as already reduced, the difference limited to
  20 mV), the chroma delay (`DeckSettings::chroma_delay_s`: U and V at baseband shifted against the luma, linearly
  interpolated; consumer decks put the colour about 0.1 µs right), ACC, and back onto the subcarrier at the exact
  phase of each sample's *actual* time, its line's timing offset included: the chroma is crystal-stable, as the
  deck's AFC and APC make it, while luma keeps the time-base error.
- **Tape and deck condition** (`colour_under::Condition`, `impair`; the default is a perfect tape on a perfect deck):
  - *Dropouts:* a Poisson count per field from the rate (stream `TD`), log-normal lengths about a median (σ 0.9,
    at most 4 lines), 15–40 dB deep with 0.1 µs raised-cosine edges, anywhere in the field, plus `edge_damage` times
    as many in its top and bottom 6% (the tape's edges). The RF envelope drops (the noise doesn't), so FM sparkle and
    streaks come out of the demodulator; each one is added to the dropout map (the deck's detector).
  - *Time-base error* (stream `TT`), added to the timing offsets: wow and flutter as three sinusoids (0.7, 3.1 and
    11.3 Hz; 60/30/10% of the peak) of absolute time, white per-line drum jitter, a tension ramp across each field,
    and the head-switch skew on the lines after the switch. The switch is `head_switch_lines` before the field's end
    (VHS: 6.5 H before the vertical sync, so 3.5 lines on 525 and 6.5 on 625), and its transient blanks the RF there.
    The AFC/APC follow the timing as a one-pole loop of 4 lines; the colour-under carrier's share of what they don't
    follow, −f_cu·(τ − loop), turns each line's chroma: hue noise of f_cu·σ rather than fsc·σ.
  - *Tracking:* the head is off its track by tracking + slant·(2·position − 1) track widths down the field. The main
    RF falls to (1 − |x|) and the neighbour is read through the azimuth loss of half a track's width at |x|: noise
    grows, and where |x| nears 1 a band of noise crosses the picture.
  - *Heads:* wear adds up to 0.25 µm of spacing and 0.15 µm of gap to the playing head (the equaliser still expects
    new heads); a clog is a two-state chain over fields (stream `TC`, episodes of 0.5 s on average, the share of time
    clogged as set) during which head 1 reads −40 dB: every other field snows.
- **Built-in TBC** (`DeckSettings::tbc`): in-deck TBCs worked on Y and on the chroma at baseband, so the engine
  corrects the timing offsets (a line TBC leaves what a 100-line loop follows, a full one nothing) and puts the
  chroma back on the subcarrier for the corrected timing. `mrvs_video::tbc` on a deck's output instead locks to its
  burst, which (crystal chroma, jittering sync) corrects only to the nearest subcarrier cycle, as burst-locked TBCs
  did on heterodyne sources.
- **Offsets and dropouts:** the input's pass through (`copy_playback_from`), plus the deck's own. Each generation's
  streams are or'ed with `generation << 16`, so generation 0 keeps the plain tags.

**The deck** (`mrvs_tape::deck`), shared by the format modules: `Machine` chains one `ColourUnder` per generation
(up to 10). Each deck splits a composite input with its tier's separation (`decode::YcSplitter`), records and plays
back, then runs its playback electronics: the DOC (`mrvs_video::tbc::doc::Doc`, which clears the map), field-recursive
luma noise reduction against the same parity a frame back (each still sample takes up to `luma_nr` of it, gated off
above 40 mV of difference), VHS HQ's YNR if set (`DeckSpec::ynr`, JVC's recursive 1H vertical comb: down the field,
each line's luma above 1 MHz less half its difference from the line above's, as already reduced, the difference
limited to 20 mV, so noise goes and detail stays) and the picture control (the luma less an RC low-pass at 2 MHz, so a causal first-order high-pass that peaks or
smears only after an edge, cored at 6 mV, times −0.4, 0, 0.3 or 0.8:
soft, edit, normal, sharp), on the picture only. Each copy is fed over a composite or S-Video link, optionally through
an external TBC; held fields are drained stage by stage in `finish`. The decks of a dub run in parallel, each a field
behind the one before it (the second plays field n − 1 while the first records field n): each still sees the same
fields in the same order, so the output is the same, a field later per extra deck, in about half the time. Tiers: consumer (notch, DOC, no TBC, no NR),
prosumer (1H comb, DOC, line TBC, light NR) and pro (2H comb, DOC, full TBC, light NR).

The deck modules share one implementation, `mrvs_tape::modules::colour_under` (`Family`: the parameters, the
spec, the refusals, the Simple mode scales and the help), with a thin module per format for its descriptor and presets.
`format.vhs` (`mrvs_tape::modules::vhs`) is the VHS module: `formats::vhs::vhs(lines, system, hq)` holds the
parameter sets (IEC 60774, with vhs-decode's `format_defs/vhs.py` and JVC's *Video Technical Guide* for the carriers,
colour-under frequencies, phase schemes, de-emphasis and clips), and the module builds a `Machine` from its settings.
- *Sets:* 525 lines are NTSC's (40 fH, `Shift90`, 1H comb) or PAL-M's (NTSC's carriers, drum and speeds; colour-under
  (40 + ⅛) fH = 631.3 kHz with `Lag90` and the 2H comb); 625 lines are PAL's, PAL-N's too (the same colour-under),
  and record SECAM as MESECAM.
  The clips are JVC's: white 160% of the sync-tip-to-white deviation and dark 40%.
- *HQ* (`hq`): JVC's four HQ items. The format's white clip goes up to 200% (525) or 190% (625) and it gains the
  detail enhancer; the deck gets the YNR and the CNR. HQ tapes keep the same bandwidth, so they play on any deck.
- *Defaults:* a used tape on a decent deck (2 dropouts a second of 15 µs, 25 ns of jitter, 1 µs of wow and of
  head-switch skew, a 0.3 µs switch transient, chroma 100 ns late); the deck's choices (separation, DOC, TBC, NR)
  default to `auto`, the tier's.
- *Presets:* fresh SP on a pro deck, home SP and EP, an HQ deck, a rental tape, a worn EP copy and a fifth
  generation (`ModuleDescriptor::presets`, applied by `Registry::params_for`).
- *Refusals:* S-Video output or dubbing link, PAL EP (no PAL deck had it) and colour systems VHS didn't record need
  *hypothetical* (on a VHS deck: `deck: svhs`, an S-VHS deck playing VHS, has both, with `Tier::yc_deck`'s
  classes). It refuses component, RF and HD.

`format.svhs` (`mrvs_tape::modules::svhs`) is the same module (`modules::colour_under::Family::Svhs`) on
`formats::svhs::svhs(lines, system, tape)`: VHS's set with S-VHS's luma (5.4–7.0 MHz carriers, low-passes at
5.6 MHz, FM high-pass 1.3 MHz, a +4 dB sub-emphasis shelf near 2 MHz, equaliser to 10.5 MHz, demodulator ±4.2 MHz,
heads with a 0.25 µm gap and 0.04 µm spacing), S-Video out, and 0.75 dB more CNR on S-VHS tape. ET (`SvhsTape::Et`)
lowers the white clip to 140% and the CNR by 4 dB; the module doubles its dropouts. Its transport defaults
(`typical(Family::Svhs)`) are the transport scale's "Good deck" level: 10 ns of jitter, 0.5 µs of wow and of skew. `tests/svhs.rs` holds the
acceptance (luma −6 dB at 5.0 ± 0.4 MHz on NTSC, PAL and PAL-M; the chroma's −3 dB point within 0.05 MHz of VHS's;
SP SNR 43–47 dB, ET 2 dB and EP 3 dB worse), the comb, the bars, the refusals and a checksum.

`format.video8` and `format.hi8` (`modules::video8`, `modules::hi8`; `Family::Video8`, `Family::Hi8`) run on
`formats::eight_mm::{video8, hi8}(lines, system, tape)` (vhs-decode's `format_defs/video8.py` for the carriers,
colour-under and phase schemes). Video8's luma runs 4.2–5.4 MHz, Hi8's 5.7–7.7 MHz, on both line counts, with a
level-dependent emphasis of 11.6 dB at τ 1.3 µs (Video8) or 0.47 µs (Hi8), a +3 dB sub-emphasis, FM high-passes at
1.9 and 1.85 MHz (above the AFM audio and the colour-under, which still leak through a little), low-passes at 3.5 and 5.4 MHz, and Hi8's clips at
220% and −90%. The chroma is under at 47.25 fH with `Invert` and a 1H comb on 525 lines, and at 46.875 fH with
`Lag90` and a 2H comb on 625 (and PAL-M, hypothetically); SECAM, hypothetical, takes a MESECAM-style path whose LO
is PAL's subcarrier plus 46.875 fH. The drum is 40 mm, the azimuth ±10°, the heads finer than VHS's (Video8 0.2 µm
gap and 0.035 µm spacing, Hi8 0.15 and 0.025; `HeadModel::wear_scale` 0.55 and 0.6 shrink
wear's added gap and spacing by the wavelength ratio to VHS's and S-VHS's, so worn heads look alike). SP and LP are NTSC's 14.345 mm/s on 20.5 µm tracks and PAL's
20.051 mm/s on 34.4 µm, LP half of each. `EightMmTape::Me` adds 1.5 dB of CNR, and the module triples its dropouts
(`Tape::dropout_scale`). Video8 has `deck: video8 | hi8` (a Hi8 deck has S-Video and `Tier::yc_deck`'s classes);
Hi8 plays out S-Video and takes the S-VHS transport defaults. Real colour systems are NTSC, PAL and B/W.
`ColourUnderFormat::tones` holds `RecordedTone`s (`ToneKind::Afm`, 1.5 MHz at 0.126; `ToneKind::Atf`, the four pilots
at 0.056, the track's by field index mod 4; VHS and S-VHS have none, so their output is unchanged). `Record` adds them
to the RF phase-continuous in absolute time, scaled by `DeckSettings::{afm, atf}` (the modules' `afm` and `atf`); the
neighbour-track read carries the previous field's pilot, and the leaks come through the playback FM high-pass and the
chroma low-pass. `ChromaUnder::rf_highpass_hz` (8 mm's `PILOT_CUT_HZ`, 0.2 MHz; `None` elsewhere) is the playback
chroma band-pass's lower skirt: `Playback` runs the equalised RF through it (a 0.08 MHz transition, 30 dB) before the
chroma path and the dub's colour-under band, taking the pilots out (the comb doesn't: they aren't at half-line offsets).
`tests/eight_mm.rs` holds the acceptance (−6 dB between 2.8 and 3.4 MHz on Video8 and between 4.6 and 5.4 MHz on
Hi8, NTSC and PAL; chroma −3 dB at 0.45–0.55 MHz on both, ATF on; SP SNR 42–46 dB on Video8 and 43–47 dB on Hi8, ME 1 dB
better, LP 2 dB worse), the comb, the tones' leaks (SNR 0.5 dB at most at nominal; AFM level 4 raises the luma error over
twice; ATF level 4 leaves under 1 mV of chroma), the bars, the refusals and two checksums. The tone levels, the emphasis curves, sub-emphasis,
filters, heads, noise, ME's figures, Video8's clips, Hi8's dark clip and the head switch are approximate.

`format.betamax` (`modules::betamax`, `Family::Betamax`) runs on `formats::betamax::betamax(lines, system,
BetaRecording { superbeta, hifi })` (vhs-decode's `format_defs/betamax.py` for the carriers and chroma). The luma runs
3.6–4.8 MHz on NTSC, 3.8–5.2 MHz on PAL and on an NTSC Hi-Fi deck, 4.75–6.15 MHz on SuperBeta, with VHS's emphasis
(14 dB at τ 1.3 µs), a +3 dB sub-emphasis, low-passes at 3.6 MHz (3.95 on SuperBeta) and FM high-passes at 1.25
(NTSC), 1.45 (PAL) and 2.0 MHz (SuperBeta, and the Hi-Fi deck's, against the AFM). NTSC: (175, 4) fH with
`Invert { head: 0 }` and a 1H comb. PAL is not PI: track A at 43.875 fH, B at 44.125 fH is `Lag90 { head: 0 }` at
(353, 8) with a 2H comb (PAL-M, a real system, takes it too: approximate values); SECAM goes under from PAL's subcarrier plus 44.125 fH.
The drum is 74.487 mm, the azimuth ±7°, the heads VHS's (`wear_scale` 1). Speeds `beta1|beta2|beta3`: the CNR is
Beta II's (45.1 dB on 525, 42.9 on 625) plus 10·log10 of the track width against Beta II's; PAL's Beta I and III are
`real: false`, and `machine()` refuses SuperBeta on 625 lines without *hypothetical*. A Hi-Fi deck adds two
`RecordedTone`s (`ToneKind::Afm`, [1.38, 1.53] and [1.68, 1.83] MHz by track, at 0.01). `Family::yc_name()` is
`Some("ED Beta")`: the `deck: beta|ed_beta` parameter, and the S-Video refusals name it.
`tests/betamax.rs` holds the acceptance (the comb cancels the crosstalk to under a tenth on NTSC Beta III and PAL;
−6 dB between 2.8 and 3.4 MHz, 3.4 and 4.0 on SuperBeta (measured ≈ 3.55), 2.5 and 3.1 on Hi-Fi, NTSC and PAL; chroma −3 dB at
0.45–0.55 MHz; Beta II SNR 0.3–2.5 dB above VHS SP, Beta I 2 dB above II, Beta III 1 dB below), the AFM leak, the bars,
the refusals and two checksums.

`format.ed_beta` (`modules::ed_beta`, `Family::EdBeta`, a Y/C family: S-Video, the Y/C tiers, "Good deck" transport)
runs on `formats::betamax::ed_beta(lines, system)`: Betamax's set with a Hi-Fi deck's tones (always on), the luma at
6.8–9.3 MHz (low-passes 6.4 MHz, FM high-pass 2.5, demod half band 5.0, clips 2.2 / −0.9), S-VHS's heads with
`wear_scale` 0.85, and Beta I and II only, at a Beta II CNR of 46.0 dB (525) / 45.9 (625). `real_system` is NTSC and
525-line B/W only. Everything past the carriers is uncertain. `tests/ed_beta.rs`: −6 dB between 5.4 and 6.0 MHz
(measured ≈ 5.8), chroma −3 dB at 0.45–0.55 MHz, Beta II SNR 0.3–2.0 dB above S-VHS SP and Beta I 2 dB above that, the
comb, the AFM's cost (none), the bars, an ED Beta deck playing Betamax, the refusals and two checksums.

`format.umatic` (`modules::umatic`, `Family::Umatic`, not Y/C) runs on `formats::umatic::umatic(lines,
system, band)` with `band: low|high|sp` (`Spec.band: UmaticBand`) in place of `speed`, whose one `Speed` is `std`.
Carriers 3.8–5.4 / 4.8–6.4 / 5.6–7.2 MHz, linear emphasis (τ 600 ns on Low Band, 800 ns otherwise, 10.8 dB),
low-passes 3.7 / 4.8 / 4.6 MHz; chroma (175, 4) on 525, (351, 8) on PAL Low Band and (473, 8) on PAL High Band and
SP (PAL-M takes PAL's), `PhaseScheme::None`, `comb_lines` 0; SECAM from PAL's subcarrier plus the colour-under. Heads
with azimuth 0 (`wear_scale` 1.4 on Low Band, 1.1 otherwise). **Guard bands**: `Speed::guard_um` (0 on every other
format) is the unrecorded strip between tracks; in `impair.rs` the head x pitches off its track is d = x(1 + g) track
widths off (g = guard / track): it keeps 1 − d of its own track and reads d − g of the neighbour's, which with g = 0 is
the old 1 − x and x exactly (unit test `guard_band_tracking`). `overlap_um` 0: no crosstalk on track. No `comb` parameter (nothing to cancel). `machine()`
refuses High Band on 525 lines without *hypothetical*. CNR per band and line count (48.0 / 51.5 / 53.3 dB on 525,
47.1 / 51.8 / 53.6 on 625) puts Low Band's SNR on Betamax Beta II's, High Band's 1 dB and SP's 2 dB above.
`tests/umatic.rs`: −6 dB between 2.9 and 3.5 MHz on Low Band (measured ≈ 3.35), 3.9 and 4.5 on High Band and SP
(≈ 4.1, 4.35); chroma −3 dB at 0.35–0.45 MHz on Low Band (≈ 0.41, its two 0.5 MHz filters) and 0.45–0.55 on
High Band and SP (≈ 0.51, 0.6 MHz ones); the SNRs; no neighbour's chroma on track or 0.2 off track, plenty
0.7 off; the bars per band; the refusals and two checksums.

**Playing on another band's deck** (#181): `format.umatic`'s `deck: tape|low|high|sp` (`UMATIC_DECKS`,
`Spec.umatic_deck: Option<UmaticBand>`, `None` = the tape's band) is the deck that plays the final tape only; earlier
dub generations play on decks of the tape's band, so a mismatch never meets the dub link. `umatic_played(tape, deck,
lines, hypothetical)` picks the band the deck plays in: Low Band tapes play as Low Band on every deck (HB and SP decks
switch down), High Band plays as High Band on HB and SP decks (the BVU-950P) and as Low Band on an LB deck, SP only on
an SP deck (on LB or HB decks refused without *hypothetical*, else played in the deck's band); an HB deck on 525 lines
is refused without *hypothetical*. `machine()` hands `umatic(lines, system, played)` to `Machine::new`'s `played`
(other families hand `format` again), and the last generation calls `ColourUnder::played_on(played)`: a no-op when it
equals the recording's set, else `Playback::new` on the deck's set (the RF rate, raster and settings are kept in
`ColourUnder` for this) plus `Playback::reading(recorded)`. Record, channel, impairments and heads stay the tape's
(U-matic's bands differ in heads only by `wear_scale`: approximate). `reading` turns on two things: a **sync-tip
clamp** after de-emphasis (each line's mean over 20–40 % of the sync pulse from 0H, inside equalising pulses too,
smoothed with a one-pole of 0.25 per line, is moved to the tip: every band has a 1.6 MHz deviation, so this brings
back the levels the LB demodulator's centre shifts), and a **colour killer** when the recorded `cycles_per_line`
isn't the deck's (no burst where it looks: no chroma, so an HB tape on an LB deck plays in B/W on PAL; NTSC's bands
all sit at 688 kHz and keep their colour). What stays wrong is physical: the tape's 800 ns pre-emphasis against the
LB deck's 600 ns de-emphasis (about +1.2 dB at 0.5 MHz) and the LB 3.7 MHz low-pass. A future SQPB (#170) or
multi-standard deck (#172) can reuse `played_on`/`reading`. Preset `hb_on_lb`. `tests/umatic.rs`: an LB tape on LB,
HB and SP decks renders bit-identical; an HB tape on an LB deck has no chroma, bar luma within 0.03, sync tip and
blanking within 0.02 V of the HB deck, −6 dB between 2.9 and 3.5 MHz; the refusals; a third checksum.

The dub link (`deck::DubLink::Dub`, `dub_link: dub`, U-matic only; refused with a `dub_tbc`): in `Machine::new` every
deck but the last hands on the dub pair, its engine built with `ColourUnder::with_dub(input, output)`. On output the
engine skips the built-in TBC (the timing stays as played) and `Playback::dub` gives the luma as usual and the
colour-under band heterodyned down, through the chroma low-pass and back up on the same carrier, at its tape level (no
rotation undone, comb, CNR, ACC or APC); the field's dropout map is cleared (the defects are in the picture now) and
`Post` is skipped. On input `Record::process_dub` takes the luma through its path and adds the band to the FM as it is
(no Y/C split, chroma low-pass, ACC or APC). The pair is handed on as S-Video at the input's rate (the band is far
below its Nyquist), not at the RF rate. Being line-locked on the tape, the band keeps in step with the luma's sync,
so only the last deck's playback puts the chroma back on a stable subcarrier, from the offsets of every generation.
`tests/umatic.rs`: three Low Band generations keep 2.6–2.8 dB more chroma at 0.5 MHz than over composite, and 0.2–0.8 dB
better chroma SNR on a grey field; one generation is the same whatever the link; a dub checksum.

**The deck's sound** (`mrvs_tape::deck_audio`, #99, #100): `AudioMachine` runs one `Generation` per copy, each
holding the deck's `LinearAudio` (`linear_audio`, the stationary head's track) and/or `HiFiAudio` (`hifi_audio`: the
Hi-Fi / AFM carriers modulated at complex baseband, sent through the rotary heads' channel and demodulated, with a
per-sample mute flag where the carrier is lost), both fed the same input and given the video's generation seeds.
`DeckTracks` says which it has and what it plays (`AudioOutput::{HiFi, Normal, Mix}`, the deck's `audio_output`):
the faster track is delayed to the slower one's latency (and the mute flags with the Hi-Fi), then `HiFi` plays the
carriers crossfading over `CROSSFADE_S` (10 ms) to the linear track while muted (8 mm, with no linear track, goes
silent), `Normal` the linear track, `Mix` the two half and half (the linear track alone while muted). A stereo deck
records a mono linear track from L+R and plays it on both channels. The played sound is the next copy's input; the
machine drops the summed latencies so block `k` out holds block `k` in. In `modules::colour_under`, `AudioSpec` holds
`linear: Option<(Layout, AudioCondition)>` (none on 8 mm), `hifi: Option<HiFiSpec>` (VHS and S-VHS with `hifi`, default
off on VHS and on on S-VHS; Betamax with its `hifi` deck; ED Beta and 8 mm always; `afm_stereo` picks 8 mm's
`HiFiTrack::eight_mm` stereo, default on for Hi8) and the switch; `HiFiSpec.condition` is
`HiFiCondition::from_video` of the deck's video `Condition` (so tracking, slant, head switch, clog, dropouts and the
transport are shared) with `afm_level` from `afm` and the record level / ALC the linear track uses. Every deck now has
the `audio` ports. `alignment_notice` checks the played track: the linear track's maximum output level, or the
Hi-Fi's `hifi_audio::MAX_LEVEL_DBU` (+10 dBu). Tests: `deck_audio`'s units (the switch and channels, the tracks lining
up in the mix, the fall back and 8 mm's mute off track, two generations repeatable), and the modules' port and
parameter tests.

**The sound in the picture's AFM tones** (#100, part 3): a `RecordedTone` with `carrier: Some(c)` is driven by Hi-Fi
carrier `c`. `AudioMachine::with_drives` keeps each generation's `HiFiAudio::modulation()` (the record side's deviation,
Hz per audio sample) as a `GenerationDrive` with its *lead*, the earlier generations' summed latency (generation `g`
records sound that late). `Machine::drive` hands it to that deck's `ColourUnder`, whose `colour_under::ToneDrive`
integrates it to phase (turns, f64, from the first sample) and `record::add_tone` adds the phase, linearly interpolated
at each RF sample's absolute time, to the tone's own; no drive (or silence) is the plain tone, bit for bit. The deck
module drives when audio is wired in, a Hi-Fi track is on and the format has a driven tone above level 0: it holds each
video field until every deck's drive reaches the field's end (`Machine::drive_covers`; each deck drops its drive's
samples behind the field it records), plays the sound's `finish` first, then records what is still held, so the
picture depends only on each port's order. VHS and S-VHS Hi-Fi decks add `formats::vhs::hifi_residue` (the Hi-Fi
carriers at `HIFI_RESIDUE_LEVEL`, −50 dB effective). Tests: `colour_under::record`'s (FM sidebands at β = 0.5 against
Bessel's, silence bit for bit, the phase across fields), `deck_audio`'s `the_sound_reaches_the_afm_tones_in_any_order`,
and `vhs`'s `hifi_residue_is_faint`.

`mrvs-tape/tests/colour_under.rs` holds the acceptance (luma −6 dB at 3.0 ± 0.3 MHz, chroma −3 dB at 0.45–0.55 MHz, SP
luma SNR 42–46 dB and the slow speeds worse, on NTSC, PAL and PAL-M), the comb's crosstalk cancellation (PAL-N too),
the bars' round trip under jitter, the refusals and a checksum; `mrvs-tape/tests/vhs.rs` the HQ items (clips; the
detail enhancer lifting small detail about 4 dB at 2 MHz and large detail under 1 dB; the YNR raising the SNR by
4.5 dB; the CNR taking 3 dB off the chroma noise), the chroma delay (Y and C together at 0, the set delay within
10 ns, fitted on Hann-windowed U/V traces), MESECAM (bars within 3° and 10% through one and two generations of a
used tape; the crosstalk it leaves, against PAL's comb; a checksum) and the presets; `mrvs-tape/tests/deck.rs` the impairments and the deck: dropouts
flagged and filled, the head switch's line and skew, jitter that follows its setting and a full TBC removes, the
hue error the APC leaves, tracking bands, clogs, wear, noise reduction, generations (a little under 10·log10 N of
noise: each copy's filters trim the last one's high-frequency noise), copies keeping their colour, and a checksum.

### Direct-FM engine (`mrvs_tape::direct_fm`)
The engine for the formats that frequency-modulate the whole composite signal, with no colour-under: LaserDisc (#35),
1-inch A/B/C (#46) and quadruplex (#47), each a `DirectFmFormat` (data only: sync-tip and white carriers, record and
playback low-passes, an optional linear emphasis shelf (`emphasis::LinearEmphasis`), clips, an optional FM high-pass,
the equaliser's top and the demodulator's band, a `Medium` and a `Recording`). There is no module yet: the first
comes with its first format; `direct_fm::reference` is a 1-inch-C-like set (525: 7.06–10.0 MHz, 4.2 MHz; 625:
7.16–8.9 MHz, 5.5 MHz; head, emphasis and CNR approximate) for the engine's tests only.
- **Input:** composite with embedded sync, 525 or 625 lines (240p/288p too), any colour system: QAM, SECAM and B/W
  are all baseband to the FM. S-Video, component, RF and HD are refused.
- **Rate:** the RF runs at 4 × 13.5 MHz (or the input's rate if higher), line-locked, as the colour-under engine's
  (`DirectFmSettings::rf_multiplier` 2 for a fast preview, where the higher carriers' upper sidebands alias).
- **Record:** low-pass, the shared sync-depth AGC, deviation units (0 at the sync tip, 1 at white), pre-emphasis,
  clips, `fm::FmModulator`, an optional high-pass.
- **Medium:** `Medium::Tape { head, writing_speed_m_s, speed }` reads through the shared `track` channel and
  impairments (`Condition`); `Recording::Field { heads, head_switch_lines }` puts one field on each track, head
  `field_index % heads`, the previous field being the neighbouring track. LaserDisc's optical medium comes with #35.
- **Segmented recording** (quadruplex): `Recording::Segmented { heads, lines_per_segment, switch_transient_us }`.
  Absolute line l is read by head ⌊l / lines_per_segment⌋ mod heads, the switch falling in the H blanking ahead of
  each segment's first line, so a fractional segment drifts from field to field (NTSC quad: 960 passes/s, ≈16.39
  lines; 625: 15.625). The neighbouring track is the RF a pass earlier. Each head's gain, spacing and timing are drawn
  once per generation (seeder stream "TH") as Gaussians of `DirectFmSettings::heads` (`HeadMatch`: r.m.s. spreads
  1 dB, 0.03 µm, 10 ns, times `mismatch`; 0 is perfectly matched heads); each head reads through its own response
  filter, and `scallop_db` lowers the RF towards both ends of each pass. On FM the gain shows as noise (no TBC can
  take it out), the timing as a step at each band, and the spacing barely at all (a symmetric tilt of the sidebands
  cancels to first order). The switch transient is a raised-cosine dip of the RF to −20 dB at the start of the front
  porch (a noise burst; a hole would spin the demodulator's phase into sync-like spikes that fool the TBC's slicer).
  The field's head-switch skew and transient (`Condition::switch_*`) don't apply; a clog takes out head 1's bands.
- **Playback:** the head equaliser, `fm::QuadratureDemod` (the carrier's centre ± `demod_half_band_hz`), low-pass,
  de-emphasis, volts. Timing offsets and the dropout map pass through and gain the machine's own.
- **TBC:** `DirectFmSettings::tbc` (default `Some(TbcSpec::default())`: full, velocity compensation, DOC, sync
  regeneration) runs the real `mrvs_video::tbc::Tbc` on each played field; its burst `Auto` reads the direct burst.
  It takes the jitter, wow and the heads' timing out to the noise floor (under 1 ns) and fills the flagged dropouts.
  Without velocity compensation each head's timing step leaves a hue ramp along the line before its band. `None`
  leaves every timing error in the output (a broken machine's look).
- **Moiré** is not painted on: the chroma rides on the FM, and where a lower sideband f_c − n·f_sc falls below 0 Hz it
  folds back up to n·f_sc − f_c, inside the demodulator's band, and beats against the carrier at |2·f_c − n·f_sc|.
  With f_c under 3·f_sc (PAL on the 1-inch carriers; NTSC on quadruplex's low band) the third-order sideband's beat
  sits in the video band and changes with the picture's level (f_c follows it); it falls with the cube of the chroma's
  saturation and leaves the band when the carrier goes up (NTSC 1-inch's 7.06–10 MHz folds it below the demodulator).

`mrvs-tape/tests/direct_fm.rs` holds the acceptance (NTSC and PAL: luma SNR over 50 dB with no noise or impairments;
bars within 0.002 in luma, 1% and 0.5° in chroma), moiré (PAL on the reference set and NTSC on a low band: a beat at
|2·f_c − 3·f_sc| within 0.1 MHz, 1.4–2 mV on a saturated field, under a quarter at half saturation or with the
carrier up, none on grey), the refusals and a checksum without the TBC. On a quadruplex-like segmenting of the
reference set (four heads): the timing bands at the segment period (all its variance explained by the segment, under
0.75 at 1.37× the period) and the heads' noise differs through the TBC, both gone with matched heads; the TBC takes
185 ns of jitter and wow down to under 5 ns, field and segmented; hue ramps of 8–10° at the bands without velocity
compensation, none with; dropouts flagged and concealed (226–499 mV r.m.s. in them bare, 11–13 mV filled); and a
segmented checksum with every impairment and the TBC.

### DV engine (`mrvs_digital::dv`)
`DvEngine` is a DV deck: it records `[DIGITAL-VIDEO]` frames as DIF frames and plays them back. A `DvSpec` sets the
bitstream (`DvKind`: DV25, DVCPRO, DVCPRO50 or DVCPRO HD with its `HdRaster`), the system (525 or 625, or `None` to follow the input's rate: 25 and
50 Hz → 625) and the aspect ratio (4:3, 16:9, or auto: 16:9 when the input is wider than 1.55:1). A `DvProfile` is a
kind on a system: its channels, tracks, heads, frame size and native format.
- **Native format** (`formats::dv25::DvProfile::format`): 720 × 480 or 720 × 576, BT.601, limited range, bottom field
  first, PAR 10:11 / 12:11 (16:9: 40:33 / 16:11, the ITU convention). DV25 is 4:1:1 co-sited on 525 and 4:2:0 with
  DV's line-sequential chroma on 625; DVCPRO is 4:1:1 on both; DVCPRO50 4:2:2. DVCPRO HD is 4:2:2 BT.709, always
  16:9: 1080i as 1280 × 1080 (59.94 Hz, PAR 3:2) or 1440 × 1080 (50 Hz, PAR 4:3), top field first; 720p as 960 × 720
  (PAR 4:3) at twice the system's frame rate. Any other input goes through the `Converter` first (raster, rate, scan,
  field order, colour model). For DVCPRO HD the converter makes the square-pixel picture (1920 or 1280 wide) and
  `Squeeze` resamples it to the recorded width through a Kaiser-windowed sinc (−6 dB at the recorded Nyquist
  frequency, 60 dB down 10% above it), luma and co-sited chroma alike: a real anti-alias filter, where the
  converter's widened cubic would let about a fifth of the detail just above Nyquist fold back.
- **Codec:** FFmpeg's `dvvideo` (`mrvs_io::RawEncoder`), which picks the profile from the raster and subsampling
  (DVCPRO 625 from 4:1:1, DVCPRO50 from 4:2:2), codes interlaced frames with the adaptive 2-4-8 DCT, and sets the
  VAUX 16:9 flag from the display aspect ratio. Each frame is one packet: a DIF frame of 120 000 (525) or 144 000
  (625) bytes, twice that for DVCPRO50 and DVCPRO HD 720p, four times for DVCPRO HD 1080i. FFmpeg flags every
  4:1:1 525 stream APT 1 (SMPTE 314M), DVCPRO's own.
- **DIF structure** (`dv::dif`): one channel (two for DVCPRO50 and DVCPRO HD 720p, four for 1080i) of 10 or 12 DIF
  sequences, each a track of 150
  80-byte blocks: header, two subcode, three VAUX, then nine groups of an audio block and 15 video blocks. The
  channels follow each other in the frame, each numbering its sequences from 0, its blocks carrying the channel in
  byte 1's FSC and FSP bits; the engine counts the tracks through all channels in order. The 135 video blocks are 27
  video segments of five macroblocks; a segment is the unit the encoder fills to a fixed size. `check_frame` checks
  every block's ID (section, sequence, number, and channel); `sta`/`set_sta` read and write a video block's error
  status.
- **Macroblock shuffling** (`dv::shuffle::macroblock`, DV25 only, for the tests): segment `s` of sequence `i` holds macroblock `s` of five
  superblocks in columns 2, 1, 3, 0, 4 and rows `i + 2, 6, 8, 0, 4` (mod 10 or 12). Superblocks are 9 × 3 16×16
  macroblocks at 625; at 525, 4½ columns × 6 rows of 32×8 macroblocks, the half column on the right 16×16.
- **Tape** (`dv::tape`): each DIF sequence is a track, recorded by the heads in turn: head A (even) or B (odd) on
  the 25 Mbit/s formats; DVCPRO50's and DVCPRO HD's tape runs faster past heads in pairs, modelled as four heads in
  turn
  (`DvProfile::heads`). A track's video sector
  is 149 sync blocks: two VAUX, the 135 video blocks in DIF order, one VAUX and 11 of C2 (outer Reed-Solomon)
  parity.
  - Error bursts (`draw_bursts`, shared with HDV's tape): a Poisson number per frame (from `field_rng(frame)` of
    stream `"DE"`), each on a random track and place, of log-normal length (σ 0.9 of the log) around the median,
    erasing consecutive sync blocks (DV stops a burst at the end of its sector).
  - C2 correction (on by default) fills up to 11 erasures per sector; beyond that every erased video block of the
    track is lost. `Tape::read` takes erasures directly, for tests.
  - Head clogs (`Clogs`, shared with HDV's tape): a chain over frames (stream `"DC"`, half a second per episode on
    average, restarted when frames aren't consecutive). A clog takes one head (every other track lost; every fourth with four heads) or, for the
    set share, all of them.
  - The result is a `Damage` map of lost video blocks. The default `TapeSpec` is a perfect tape.
- **Concealment** (`dv::conceal`), per video segment, since bits overflow between a segment's macroblocks:
  - *Previous frame* (decks' way): each bad segment is replaced by the last good copy of it, with STA `0xA`
    ("replaced by the previous frame's data"; `0xE` for a segment not read yet, taken from black). DV's segments are
    independent, so the stream stays valid and decodes to exactly the previous frame's five macroblocks.
  - *Grey* and *none*: bad blocks are garbled (stream `"DX"`) and their segment flagged STA `0xF`. *Grey* decodes
    the picture with grey segments, as most players show `0xF`; *none* decodes the data as it is (FFmpeg keeps only
    the DC of a segment it finds damaged).
  - *Total loss* (every segment bad): freeze (the store, i.e. the last picture), or the deck's blue or black
    screen, DIF frames encoded once when the engine is built.
- **Playback:** FFmpeg decodes each DIF frame (`RawDecoder`) for the `[DIGITAL-VIDEO]` output; the DIF frames the deck
  outputs are the `[RAW-VIDEO]` output (`.dv` through the `Writer`, `Container::Dv`, which the Raw Digital Output
  writes from a pipeline). A render that starts mid-stream (`--range`) starts with an empty concealment store, so its
  first damaged blocks are black.

`format.minidv` and `format.digital8` (`mrvs_digital::modules::dv25`) are the consumer DV25 modules: one engine, two
names (Digital8 is miniDV's bitstream on Hi8/Video8 tape). `format.dvcam` (DV25 on 15 µm tracks), `format.dvcpro`
(DVCPRO, 4:1:1), `format.dvcpro50` (4:2:2, two channels) and `format.dvcpro_hd` (a raster setting, 1080i or 720p
or auto from the input, in place of the aspect ratio, and a 59.94 or 50 Hz standard) are the professional ones
(#31), with the same settings and presets but a cleaner default tape (0.3 bursts a second, median 4 sync blocks: the Tape condition scale's level
1). Output 0 is the decoded picture, output 1 the DIF stream.
- *Settings:* standard (auto, 525, 625), aspect (auto, 4:3, 16:9), tape errors and burst length, head clog (and,
  advanced, both heads), concealment, total loss and, advanced, the error correction.
- *Defaults:* a used tape: one burst a second with a median of 6 sync blocks, so most are corrected and a few
  blocks are concealed every few seconds.
- *Presets:* fresh, used, worn, clogging head, dying tape (grey errors, blue screen); Digital8 adds an old Video8
  tape.

`mrvs-digital/tests/dv.rs` checks every DIF block's ID in a recording of each bitstream (DVCPRO50's channels too), the macroblock map against FFmpeg's decoder
(wiping each segment of a frame in turn changes exactly its five macroblocks, in every plane), the acceptance (a clean
recording within ±0.5 dB of `dvvideo` alone, per plane, on a zone plate and bars, for every bitstream and system, and
the same DIF frames whether the input arrives at 4:4:4 or already native), the `[RAW-VIDEO]` output of every DV
module captured through a graph and muxed to `.dv` (read back with the system, field order, subsampling, siting and
16:9 flag intact), conversion of HD input, and DVCPRO HD: every raster from its own HD input (valid four- or
two-channel DIF frames, within ±0.5 dB of `dvvideo` alone), the module's `.dv` read back at its raster, field order
and pixel aspect, and the squeeze (a luma grating at 40% of the recorded Nyquist frequency passes whole; one at 125%
is filtered out, not aliased).
`mrvs-digital/tests/damage.rs` holds the damage acceptance (on a worn tape, every frame is its clean decode except
for the lost segments' macroblocks, which are exactly the previous output frame's, sample for sample, and every DIF
frame stays valid), concealment's STA flags, a burst landing in five superblock rows and columns and never a band,
C2's 11-block cliff, clogs losing every other track, freeze and the blue and black screens, errors flagged `0xF`
and shown grey or as they are, a checksum of the damage, every preset of every DV module, and the damage of DVCPRO50's
and DVCPRO HD's frames over all their channels (four heads' clogs, C2 per track, total loss, a dying tape's stream
still valid).

### MPEG engine (`mrvs_digital::mpeg`)
`MpegEngine` records `[DIGITAL-VIDEO]` frames as MPEG-1 or MPEG-2 and plays them back, for every MPEG-family format (DVD,
Video CD and Super Video CD so far). An `MpegSpec` sets the codec, the coded format, the rate control (`RateControl`: VBR or CBR, average
and peak rate, VBV buffer), the GOP (`Gop`: N, B-pictures, closed), one or two passes, the encoder's effort, soft
pulldown, the player's output and the medium's container (`ContainerHint`, on the `[RAW-VIDEO]` stream).
- **Conversion:** the `Converter` to the coded format, per field (`RateMode::PerField`), so 59.94p input becomes real
  fields and 23.976p a hard 2:3 when pulldown is off. 24 frames/s film coded at 23.976 (pulldown, or a Video CD's
  film) is relabelled 23.976, every frame kept.
- **Codec:** FFmpeg's `mpeg2video` (`RawEncoder`) with `b`, `maxrate` (`minrate` too for CBR), `bufsize`, `g`, `bf`,
  `+cgop`, `sc_threshold` off and `strict_gop` (GOPs of exactly N), and a sequence display extension with
  `video_format`. *Authoring* adds rate-distortion mode decisions, trellis quantisation, 10-bit DC, the intra VLC table,
  the non-linear quantiser (`qmax` 28, its limit) and, when interlaced, the alternate scan; *real-time* keeps FFmpeg's
  plain defaults, so recorders block sooner, as their hardware encoders did. MPEG-1 (`mpeg1video`) has none of
  MPEG-2's extensions, 10-bit DC, intra VLC table, non-linear quantiser or alternate scan, so those go to MPEG-2
  alone; it gets `me_range` 64 instead, so FFmpeg sets the constrained parameters flag where the raster, rate and
  buffer allow. Each packet is one coded picture, lasting a frame (FFmpeg leaves the duration unset; the engine
  fills it in, so a disc's layout can time its audio); an I-picture's packet carries the sequence and GOP headers.
- **Two passes** (`mrvs_io::Spool`): the first pass codes the frames as they arrive (keeping only the statistics,
  `Pass::First`) and spools them as 8-bit codes to a temporary file (exact: the encoder quantises to 8 bits), removed
  when the engine goes. `finish` opens the second pass (`Pass::Second`), and `drain` codes and plays it a GOP at a
  time.
- **Soft pulldown** (`mpeg::pulldown`): film is coded as 23.976p, then each packet is patched: `frame_rate_code` 4,
  `progressive_sequence` 0, and per picture `progressive_frame` with `top_field_first` / `repeat_first_field` in the
  cadence (1,1) (0,0) (0,1) (1,0) by display index. Timestamps move to a field time base, picture `k` starting at field
  ⌈5k/2⌉. The phase matches the `Converter`'s 2:3, so the interlaced player's output is exactly the `Converter`'s 2:3
  of the decoded film frames.
- **The elementary stream** (`mpeg::es`): start codes and the header fields MRVS reads or rewrites (sequence header and
  extension, GOP header, picture header and coding extension), and `pictures`, each coded picture with its headers in
  force, its bytes and its displayed fields.
- **Rules** (`mpeg::check`): `check(es, &Limits)` lists what a stream breaks: the syntax (`Syntax::Mpeg1`, no
  sequence extension; or `Mpeg2` with its profile and level and chroma format), raster, frame rate, aspect (MPEG-1's
  pel aspect codes; MPEG-2's 16:9 only at some widths), VBV size, the `bit_rate` field (with MPEG-2's extension
  bits), GOP length in displayed fields, open GOPs, and the peak: no run of pictures may hold more than the peak rate
  over their duration plus a full VBV buffer.
- **The medium** (`Medium`): each coded picture, in coded order, loses the byte ranges the medium says; a picture lost
  whole isn't decoded (an empty packet would end the decoder's stream). A module installs its medium with
  `set_medium` once it has its seeder.
- **Damage through prediction** (`OnError`): in coded order, an I-picture is tainted by its own damage, a P-picture
  also by its reference, a B-picture by either of its two (at a closed GOP's start, only the I-picture). *Skip* shows
  what FFmpeg decodes; *freeze* shows the last untainted picture in place of every tainted one (and of lost ones).
- **Playback:** FFmpeg decodes (`RawDecoder::decode_timed`, with its concealment), and pictures are put in display
  order by timestamp. The decoder outputs in display order, so a picture arriving means every earlier one missing is
  lost, and the last picture is shown again in its place: a picture for every coded one, whatever the medium did. The
  player then outputs the pictures (`PlayerOutput`): *interlaced* puts film through 2:3 to 29.97 frames/s top field
  first and outputs full-height progressive pictures as interlaced frames (SIF stays as it is); *progressive* outputs
  them as decoded; *TV*, a (Super) Video CD player's, is *interlaced* followed by the full BT.601 raster: SIF's
  lines doubled into both fields by a nearest-neighbour `Converter` (film through 2:3 on the way), then pictures
  narrower than 720 scaled across onto its nominal picture (352 → 704, 480 → 720). The player's conversions are
  `Converter` stages, flushed in turn at the end. The coded pictures, after the medium, are the `[RAW-VIDEO]` output.

`formats::dvd` holds the DVD-Video Book's numbers: `DvdStandard` (525 or 625 by rate; 36 or 30 fields a GOP, 15 or
12 usually, `video_format`), `Resolution` (720, 704, 352 half D1, 352 SIF), `native` (4:2:0 MPEG-2 siting, BT.601,
the ITU PAR: 10:11 at 720 and 704, 20:11 at 352, 40:33 for 16:9; film 23.976p), 9.8 Mbit/s video in a 10.08 Mbit/s
mux, the 1 835 008-bit VBV buffer, and `limits` for `check`. `formats::vcd` holds the Video CD's (White Book):
SIF 352 × 288 / 240 progressive with MPEG-1's centred chroma, 4:3 (12:11 / 10:11), 25, 29.97 or 23.976 frames/s,
a constant 1 150 000 bit/s through 327 680 bits of VBV buffer, GOPs of 15 or 18 (FFmpeg's `-target vcd`), and
`limits`: MPEG-1, pel aspect 8 (625) or 12 (525), the constrained parameters flag not required (FFmpeg's own
`-target vcd` streams leave it clear). `formats::svcd` holds the Super Video CD's (IEC 62107): MPEG-2 MP@ML at
480 × 576 / 480, interlaced or progressive, 4:3 or 16:9, film 23.976p with soft pulldown, up to 2.6 Mbit/s of video
(FFmpeg's `-target svcd`: 2.04 average, 2.516 peak) through DVD's VBV buffer, GOPs of 15 or 18, and `limits`. Its
480 samples are ⅔ of BT.601's 720 (9 MHz), so `aspect::nominal` takes ⅔ of 704 as the nominal picture (469⅓
samples, centred) and the ITU PARs are 3/2 of D1's: 18:11 and 15:11 for 4:3, 24:11 and 20:11 for 16:9.

### Optical discs as a medium (`mrvs_digital::dvd`)
`DiscMedium` is the MPEG engine's `Medium` for a disc, a DVD or a (Super) Video CD's CD (`DiscMedium::on(disc, pack format,
…)`): it lays the title's coded pictures out in sectors, finds each sector on the disc, and cuts the bytes of the
ones the drive can't read, as a player's demuxer skips them.
- **Layout** (`dvd::layout`, a `PackFormat`), as FFmpeg's muxers write it. A DVD's VOB (`layout::DVD`, the `dvd`
  muxer): a navigation pack at each GOP (VOBU), then 2048-byte video packs, a 14-byte pack header and a 9-byte PES
  header each, plus 10 bytes of PTS and DTS where a picture starts. A 192 kbit/s AC-3 track's packs are interleaved
  between video packs as its time comes: the graph carries only the video, but a disc's sectors are shared. Without
  audio, a recording's layout takes exactly the sectors the muxed `.vob` does (a test checks). A Video CD's system
  stream (`layout::VCD`, the `vcd` muxer): one 2324-byte pack a Mode 2 Form 2 sector, a 12-byte MPEG-1 pack header
  and one PES packet, 7 bytes of header or 16 when a picture starts in it (stamped once); a 224 kbit/s MP2 track's
  packs (with the White Book's 20 bytes of padding) interleaved, and the disc's 75 sectors a second kept: by each
  picture's start at least that many have gone, after the system header and the buffer's preload (7 sectors). The
  muxer writes empty sectors where there is nothing to send, so the layout matches it to a sector or so (a test
  checks, on 525 and 625). A Super Video CD's program stream (`layout::SVCD`, the `svcd` muxer): the same sectors
  with a 14-byte MPEG-2 pack header and one PES packet, 10 bytes of header or 20 when a picture starts in it; a
  system-header pack first and no sector rate, so no empty sectors (the layout matches the muxer to the sector).
- **Geometry** (`dvd::disc`, a `Disc`: data radius, pitch, sector length, capacity, the laser spot at the surface
  and the `Correction`). `disc::DVD` (ECMA-267, single layer): the data zone starts at physical sector 0x30000,
  24 mm out; the track pitch is 0.74 µm and a channel bit 0.1333 µm, so a sector (26 sync frames of 1488 channel
  bits) is 5.157 mm of track and an ECC block (16 sectors) 82.5 mm. `disc::CD` (74 minutes, IEC 60908): the program
  area from 25 mm, 1.6 µm pitch, 1.2 m/s, so a sector (98 frames, 1/75 s) is 16 mm and 333 000 of them reach
  57.8 mm. Sector `n` is at r = √(r₀² + n·L·p/π), after (r − r₀)/p turns; the 2 298 496 sectors of 4.7 GB end just
  inside 58 mm. The title starts `position` of the way through the data zone. The module's free functions and
  constants are the DVD's.
- **Scratches** (`dvd::damage`, stream "DS", drawn once for the disc): straight segments uniform over the data zone's
  area, of log-normal length (median 15 mm) and width (the setting's median), heading radially (± 10°), any way, or
  along the track (± 2°). Turn by turn as the reading goes out, each scratch's crossings with the turn's circle
  erase width + half the laser spot (0.5 mm on a DVD, 0.8 mm on a CD: NA 0.45 through 1.2 mm of polycarbonate) over
  sin φ (φ the angle to the track), at most the scratch's extent along the track or the arc of the turn that fits in
  its width.
- **Disc rot** (stream "DR", per ECC block or CD sector, seeded by its place): Poisson spots, `rot` × 0.1 per DVD
  ECC block's length of track (82.5 mm) at the rim, falling to a tenth of that at the data's start (∝ 0.1 + 0.9x³),
  of log-normal length (median 3 mm).
- **Error correction** (`Correction`): on a DVD (`Block`), RS-PC's PO code fills 16 erased rows of an ECC block's
  208: 6.35 mm of erased track in all. A block with more erased is unreadable, all 16 sectors; one with less reads
  perfectly (the cliff). On a CD (`Circ`), each sector is judged: CIRC's C2 code fills four erasures a codeword, and
  its de-interleaving spreads a burst's frames four apart over 108 frames, so it fills 2.4 mm of erasure within the
  17.6 mm before a sector's end; more, and the sector is lost (Mode 2 Form 2 has no further layer). A sector's
  erasures are those from 17.6 mm before it to its end, its own rot and the last sector's. Without correction, every
  sector an erasure touches is lost (on a CD, with the interleave's spread). Units are judged once, in order, and
  forgotten.

`mrvs-digital/tests/disc.rs` checks a radial scratch corrected (and without correction, a sector or two lost per turn,
a turn's sectors apart), the cliff (6.15 mm erased is corrected, 6.55 mm loses whole ECC blocks), a scratch along the
track losing whole blocks a turn apart (and the same scratch across the track corrected), rot worse at the rim
(whole blocks), scratches drawn running their way and a played disc losing nothing, the layout against the muxer,
and the acceptance: a bad sector in a GOP's first P-picture spoils the rest of that GOP (11 of 12 pictures) and
nothing else, every other picture exactly the clean decode, skipping decoding through it and freezing holding the
picture before, the damaged stream still demuxing and decoding from a `.vob`; `format.dvd` with 200 scratches
losing sectors and still giving a picture per frame under both player settings, every damage preset, and a damage
checksum (`the_damage_is_locked`). For the CD (#33): its geometry, CIRC correcting 2.2 mm and losing a sector or two
a turn at 2.6 mm (which a DVD corrects), a hairline lost without correction, and light scratching (20 scratches
0.4 mm wide, each way) losing more of a CD's track than of a DVD's.

`format.dvd` (`mrvs_digital::modules::dvd`) is DVD-Video. Output 0 is the player's picture, output 1 the coded
pictures (`ContainerHint::MpegPs`: a `.vob`, or a `.m2v`).
- *Settings:* standard, resolution, aspect, film (soft pulldown or not), rate control, bit rate and peak (Mbit/s),
  two passes, GOP length (0 auto) and B-pictures, and, advanced, closed GOPs and the encoder; the disc (scratches,
  their direction, rot, and, advanced, scratch width, error correction and the title's position); the player's
  behaviour on read errors and its output.
  `mpeg_spec` turns them and the input into an `MpegSpec`: the coding from the input (film, progressive at the
  standard's rate, else interlaced in the input's field order, top field first from progressive), 16:9 for input
  wider than 1.55:1 at 720 and 704, and a GOP longer than DVD allows in fields refused.
- *Defaults:* VBR at 6 Mbit/s (9.8 peak), one pass, 720, auto GOP with two B-pictures, closed, authoring; a played
  disc (three fine radial scratches, all corrected); a skipping, interlaced player.
- *Presets:* Hollywood (7 Mbit/s two-pass), recorder XP (9), SP (5), LP (2.5, half D1), EP (1.6, half D1), SLP (1,
  SIF), budget (3 Mbit/s CBR); and the disc's, setting only its damage so they combine: pristine, played, rental (30
  scratches any way), badly scratched (15 along the track) and disc rot (0.8).

`format.vcd` (`mrvs_digital::modules::vcd`) is Video CD. Output 0 is the player's picture (by default a TV player's
576i / 480i, else SIF as decoded), output
1 the coded pictures (`ContainerHint::Vcd`: a `.mpg` in the Video CD's sectors).
- *Settings:* standard, film (23.976 on 525 or converted), two passes, GOP length (0 auto) and B-pictures, and,
  advanced, closed GOPs and the encoder; the disc, as DVD's (CIRC for error correction); the player's output (TV or
  as decoded) and behaviour on
  read errors. The rate is fixed: CBR 1.15 Mbit/s, VBV 327 680 bits. `mpeg_spec` refuses a GOP longer than the
  standard's fields.
- *Defaults:* auto GOP with two B-pictures, closed, authoring, one pass; a handled disc (three fine radial
  scratches, which CIRC corrects); a skipping TV player.
- *Simple mode:* the disc's scale, with fewer scratches than DVD's for the same words (from the share of GOPs broken
  over 20 discs, two minutes from the start: nothing up to about 10 fine radial scratches, then a cliff, as a
  cluster of crossings that beats CIRC does so at every turn they share).
- *Presets:* pressed (authoring, two B-pictures) and burned CD-R (real-time, none); and the disc's: pristine,
  played, rental (15 scratches any way), badly scratched (10 along the track) and disc rot (0.8).

`mrvs-digital/tests/vcd.rs` checks every preset on 525 and 625 against the Video CD's rules (MPEG-1 without
extensions, SIF, pel aspect 12 / 8, `bit_rate` 1.15 Mbit/s, VBV 20, constrained parameters, the GOPs, IBBP or IPPP),
a stream coded with FFmpeg's `-target vcd` settings passing and MPEG-2, a D1 raster and a 2.5 Mbit/s stream with a
bigger buffer caught, the constant rate a second at a time, film at 23.976 (frame_rate_code 1; 2:3 to 29.97 on the
TV player), the TV player's picture (every line in both fields, the margins blank, the SIF picture scaled), the `mpg` port
through a graph written as the Video CD's `.mpg` (whole 2324-byte sectors, each a pack or empty, MPEG-1 pack
headers, 75 sectors a second, read back as SIF with every picture), the layout against FFmpeg's `vcd` muxer, and
#33's point: a scratch erasing 2.6 mm a turn, which a DVD corrects (every picture the clean decode), breaking the
Video CD up.

`format.svcd` (`mrvs_digital::modules::svcd`) is Super Video CD. Output 0 is the player's picture, output 1 the coded
pictures (`ContainerHint::Svcd`: a `.mpg` in the disc's sectors). It shares the CD, the encoding and player
parameters, the disc's scale and presets and the module itself (`CdModule`, the MPEG engine playing from a CD laid
out in a `PackFormat`) with `format.vcd` in `modules::cd`.
- *Settings:* standard, aspect ratio, film (soft pulldown on 525, or converted), rate control, bit rate and peak,
  two passes, GOP length (0 auto: 18 / 15, 12 for film) and B-pictures, and, advanced, closed GOPs and the encoder;
  the player's output (TV or as decoded, shared with `format.vcd`); the disc, as the Video CD's. `mpeg_spec` codes the input as DVD's does (film, progressive at
  the standard's rate, else interlaced), takes 16:9 for input wider than 1.55:1, and refuses a GOP longer than the
  standard's fields.
- *Defaults:* VBR at FFmpeg's target rates, one pass, two B-pictures, closed, authoring; a handled disc; a skipping
  TV player.
- *Simple mode:* the disc's scale (the Video CD's) and Compression (2.6 down to 0.6 Mbit/s).
- *Presets:* pressed (2.3 Mbit/s VBR), burned CD-R (real-time, a constant 2.04), a film on two discs (1.5 Mbit/s,
  two passes); and the Video CD's disc presets.

`mrvs-digital/tests/svcd.rs` checks every preset on 525 and 625 against the Super Video CD's rules (480 × 480 / 576,
4:3, interlaced as the input, the GOPs, 720 samples from the TV player), a stream coded with FFmpeg's `-target svcd` settings passing and MPEG-1, a
D1 raster and DVD's 9.8 Mbit/s caught, the sequence header's peak rate and VBV, film's pulldown (24 pictures, 60
fields; 24 frames as decoded) and 16:9 from HD input, the `mpg` port through a graph written as the disc's `.mpg` (whole sectors, MPEG-2
pack headers, read back at 480 with every picture), and the layout against FFmpeg's `svcd` muxer. Over clips much
shorter than 75 pictures, lavc's second pass can't fit 1.5 Mbit/s round the I-pictures and refuses to open.

`format.hdv` (`mrvs_digital::modules::hdv`) is HDV. Output 0 is the deck's picture, output 1 the coded pictures
(`ContainerHint::MpegTs`: a `.m2t`). The format's numbers are in `formats::hdv` (`HdvSystem`: raster, pixel aspect,
rate, frame rate for an input, usual GOP, closed GOPs, `profile_level` by frame rate, `limits`); `hdv::ts::TsLayout` places each picture's bytes in
the transport stream's 188-byte packets (one PES per picture, audio and PSI packets by the time recorded), and
`hdv::tape::TapeMedium` plays them back from tape.
- *Settings:* system (auto by the input's height), film (`flags`, Sony's 24A: soft pulldown; `fields`, Canon's
  24F: the engine's per-field conversion makes the 2:3 and it is coded as 59.94i), and, advanced, the encoder; the deck's output (HD output or
  as decoded) and on errors. `mpeg_spec` takes the frame rate from the input's family (`HdvSystem::frame_rate`),
  codes film with pulldown on HDV 1080 at 59.94, progressive input at the system's rate as progressive, the rest
  interlaced top field first (HDV 720 always progressive), CBR at the system's rate through High-1440's VBV buffer,
  N from `usual_gop`, M = 3. Two `MpegSpec` fields serve it: `psf` (HDV 1080's progressive pictures patched after
  coding to an interlaced sequence flagged `progressive_frame`, `pulldown::patch_psf`) and `level` (FFmpeg's level,
  with Main Profile, which FFmpeg otherwise picks from the raster alone: High for 720p at 59.94).
- *Player:* the engine's TV player scales 1440 × 1080 to 1920 square pixels (`tv_stages`), and its interlaced player
  sends progressive 1080 as interlaced frames, as it does 480 and 576; 720p goes out as it is.
- *Tape* (`hdv::tape`, the engine's `Medium`, installed with the seeder on the first frame): the packets fill each
  track's video sector (135 sync blocks of 77 bytes) one after another, running on across sync blocks and tracks;
  ten or twelve tracks to a DV frame time (59.94 or 50 Hz family, from the coded frame rate). DV's `draw_bursts`
  and `Clogs` draw each frame time's bursts and clog, a burst running on over up to 16 tracks. The outer code is
  an ECC block of 16 tracks: it corrects up to 176 erased sync blocks (a clogged head's tracks count whole);
  beyond that every erased sync block's packets are lost, and their bytes cut from the pictures. Frame times are
  drawn lazily as playback reaches each block, and what is played is dropped. `TapeMedium::erase` forces a burst
  for tests. HDV 1080's stream (about 26 Mbit/s) slightly overfills a DV video sector's 24.9, so the tape runs some
  4 % long against the clock; the 16-track interleave is from a forum thread on HDV 1080, given to HDV 720 too.
- *Tape settings:* DV's (errors, burst length up to 1000 sync blocks, clog, both heads, error correction), with
  HDV's own presets and scales (the heads scale's numbers are DV's, `dv25::HEAD_ROWS`).
- *Defaults:* the system from the input, film auto, real-time encoder, HD output, skip on errors; a fresh tape
  (0.3 bursts a second, median 20 sync blocks: a break-up every few minutes), clean heads.

`mrvs-digital/tests/hdv.rs` records 1080i50, 1080i59.94, 1080p25, film on 59.94, 720p50, 720p59.94, 720p25 and
720p23.976 and checks each against HDV's rules (MP@H-14, or MP@HL at 59.94; raster, 16:9, VBV, GOP fields, peak),
the sequence and picture flags (1080 interlaced with PsF and film pictures flagged progressive, 720 progressive), N
and M, the constant rate (bits within a VBV buffer of rate × time) and the deck's output; and the `m2t` port through a graph muxed as a
transport stream (188-byte packets, read back at 1440 × 1080 with every picture); and film both ways (24A: 24
flagged pictures, film frames as decoded; 24F: 30 interlaced pictures, none flagged; 60 fields a second either way).
The acceptance test erases a track and a half in a P-picture three after the second GOP's I-picture (more than the
block corrects) and checks that exactly the pictures from the B-pictures before it to the last before the next
I-picture differ from a clean playback (14 pictures, 0.56 s at 50i), and that 176 erasures in the block leave
nothing. `hdv::tape`'s unit tests check the block's limit, a clogged head's share and the seeding.

`mrvs-digital/tests/dvd.rs` checks every preset on 525 and 625 against the DVD-Video rules (and its sequence header:
raster, 4:3, `bit_rate` the peak, VBV 112, closed GOPs, IBBP), the checker catching a 30-picture GOP and a 15 Mbit/s
stream, the `vob` port captured through a graph and written as `.vob` (2048-byte packs) and `.m2v` (read back with
raster, field order, 16:9 and every picture), film's pulldown flags and timestamps and the interlaced player's output
against the `Converter`'s 2:3 sample for sample, one and two passes on the average rate (two streaming out through
`drain`, also through a graph), the rasters (1080p25 coded progressive, SIF, letterboxing at 352), a lost picture
repeating the last, and MPEG-2's artefacts growing as the rate falls: on a zone plate beside moving edges, PSNR falls
and blocking and mosquito noise (`mrvs_measure::coding`) grow from Hollywood through SP to budget, and PSNR falls and
blocking grows from LP to EP.

### Validation (`mrvs-measure`)
Modules prove their accuracy with tests that run test patterns through them and compare the measurements with the
real format's published figures. `mrvs-measure` is a dev-dependency only; it never ships in a binary.

- **Measurements** (`measure`). Each takes the pattern's `Geometry` and the lines to measure (`waveform::Line`: samples on the pattern time axis, in normalised units, black 0 and white 1), and averages over the lines.

  | Measurement | Pattern | Method |
  |---|---|---|
  | Frequency response | Multiburst | Least-squares sinusoid fit at each packet's known frequency over its flat middle. Luma is relative to the white/black flag, chroma to the nominal amplitude |
  | Frequency response | Sweep | Short-window fits against the exact sweep phase, after removing the bulk delay found by cross-correlation. Accurate to ±0.1 dB where the response changes by up to about 20 dB/MHz; steeper features need the multiburst |
  | −3 dB bandwidth | Either | Linear interpolation on a measured response |
  | SNR | Flat field | Each line's straight-line trend is removed. Unweighted SNR is band-limited to 4.2 MHz (525) or 5.0 MHz (625); weighted SNR uses the unified weighting network (ITU-T J.61 / CCIR 567). Both are nominal luma amplitude over r.m.s. noise |
  | Chroma/luma delay and gain | Modulated pulse | Component: Pb/Pr pulse peak against the Y pulse peak. Composite: luma through a 1.5 MHz low-pass against the chroma envelope. Peaks are fitted parabolas |
  | Differential gain and phase | Modulated staircase | Subcarrier amplitude and raw phase per step, relative to the blanking-level step |
  | K-factor | Pulse and bar | 2T pulse over bar amplitude, pulse half-amplitude duration, bar tilt |
  | Timing jitter | Any `[ANALOG-VIDEO]` field | 0H of every normal line from the interpolated 50% sync crossing, plus its timing offset. Line-to-line r.m.s., r.m.s. and peak-to-peak, in ns |
  | Vectors | Colour bars | Bar amplitude and phase |
  | SC/H | Any composite or S-Video field | The burst fitted at fsc on a time axis from the line's measured 0H, turned back by its nominal angle: the +U reference phase at 0H, without the phase table |
  | Component vectors | Colour bars on YPbPr | Mean Y, Pb and Pr over the middle of each bar, Pb/Pr turned into U/V, so a decoder's output compares with the encoded bars |
  | PSNR | Any `[ANALOG-VIDEO]` field against a reference | Over given lines and a window of the active line, in normalised units (peak 1) |
  | Blocking (`coding::blockiness`) | Any `[DIGITAL-VIDEO]` frame against its reference | The coding error's mean step across 8-sample block boundaries over its mean step inside blocks: about 1 for noise-like error, more when blocks are off by their own amounts |
  | Ringing (`coding::ringing`) | Any `[DIGITAL-VIDEO]` frame against its reference | Mosquito noise: the r.m.s. coding error over the flat samples of the 8 × 8 blocks that hold an edge |

  Composite subcarrier measurements demodulate against each line's exact subcarrier phase, as a burst-locked vectorscope does, so a time-base error moves a line without rotating its colours. Composite chroma bandwidth is measured after a decoder (`chroma_bandwidths` in `mrvs-video/tests/decode.rs`).
- **Audio measurements** (`audio`, #97). Each takes one channel's samples and its rate; levels are in dBFS (a sine whose peaks touch full scale is 0 dBFS, whatever the detector). Filters are applied in the frequency domain over the whole capture: zero phase, the exact analytic curves, band-limited to AES17's 22 Hz–22 kHz.

  | Measurement | Method |
  |---|---|
  | Level, SNR | Unweighted, A (IEC 61672-1), ITU-R BS.468-4 or ARM (468 at 0 dB at 2 kHz). R.m.s., or the 468 quasi-peak meter: two peak rectifiers in tandem, their time constants fitted to the standard's tone-burst tables (every reading within its limits) and calibrated at 1 kHz |
  | Frequency response | Least-squares fit at each tone of stepped tones or a multitone (on whole cycles), measured over reference |
  | THD+N, THD | The fundamental's frequency refined by the least residual, fitted and removed; the band-limited residual over the whole (THD: fitted harmonics over the fundamental) |
  | Crosstalk | Selective fit at the tone on the undriven channel over the driven one |
  | Wow and flutter | 3150 Hz tone demodulated to its instantaneous frequency; drift, unweighted peak (0.5–200 Hz) and weighted peak and r.m.s. The weighting peaks at 4 Hz as IEC 60386's does, but is not checked against the standard's table; readings away from 4 Hz are approximate. The reading is a peak, not the standard's slow quasi-peak, so the two agree on steady fluctuations |

- **Harness** (`harness`):
  - `capture` builds `pattern source → module under test → test.capture`, runs it sequentially, and returns what the module produced, with the pattern's geometry.
  - `capture_graph` runs any graph with a `test.capture` sink after a given node and returns what it captured, with the sources' expected unit count (for testing source modules that read files). `capture_port` does the same from another output port, and the sink also takes `[RAW-VIDEO]` (a format module's bitstream output).
  - `measure_response` and `assert_response(registry, &ResponseTest { stage, source, stimulus, channel, expected, tolerance_db })` check a luma or chroma response at given frequencies. On failure, `assert_response` panics with a measured-vs-expected table.
  - The `test.capture` sink is registered only by `register_test_modules` (or `test_registry`), so it never appears in user registries.
- **Golden snapshots** (`golden`):
  - `assert_golden(dir, name, &Frame | &AnalogField, Tolerance)` compares against `<dir>/<name>.png`. Each reference is a 16-bit greyscale PNG with the planes or channels stacked top to bottom, −0.5…1.5 mapped onto the full range (Cb/Cr shifted by +0.5; analog in volts).
  - A comparison passes when luma SSIM ≥ 0.995 and every plane's PSNR ≥ 45 dB. That catches regressions without blocking small, legitimate changes.
  - On a mismatch, `<name>.actual.png` and an amplified difference are written to `target/golden/`. `MRVS_UPDATE_GOLDEN=1` rewrites the references. They live in each crate's `tests/golden/`.

### Media I/O (`mrvs-io`)
- **Reading** (`Input`): any video FFmpeg decodes becomes `[DIGITAL-VIDEO]` frames.
  - Planar Y'CbCr 4:2:0/4:2:2/4:4:4/4:1:1/4:1:0 and planar GBR, at 8–16 bits, are copied code for code. Anything else (NV12, P010, packed YUV or RGB, grey) goes through swscale to the planar format with the same layout and the next depth up.
  - Metadata comes from the stream, with the first decoded frame's interlace flags taking precedence over the stream's field order (a parser's guess for H.264 in MP4). Missing values are guessed: colorimetry from the height (480 → BT.601 525, 576 → 625, else BT.709), siting from the codec (DV 625 4:2:0 → DV PAL siting, MPEG-1 → centred, else left). DV 625 4:2:0 is always read as DV PAL siting, since FFmpeg reports it as top-left, and top-left siting without vertical subsampling (DV 525's 4:1:1) reads as left. `InputOverrides` replace anything.
  - **The frame rate is assumed constant.**
  - Field-coded HEVC (x265 `interlace=tff|bff`) decodes in FFmpeg 8.1 as half-height pictures flagged interlaced, the top field flagged top-field-first, and the stream reports the field size and rate. `Input` recognises it (HEVC whose first two pictures are flagged with opposite parities) and weaves each pair (`Frame::weave`) into a frame at half the picture rate; a last unpaired field is dropped.
- **Writing** (`Writer`): one video stream and optional audio, into MKV, MP4, MOV, MXF, DV, VOB, MPEG-TS, MPG or a
  (Super) Video CD's MPG, or video alone into an M2V elementary stream. VOB is FFmpeg's `dvd` muxer at the DVD's 10.08 Mbit/s
  mux rate: 2048-byte packs, each with a pack header, and a navigation pack at each I-picture. `Container::Vcd` is
  the `vcd` muxer with 2324-byte packets at 1 411 200 bit/s (75 sectors a second), for MPEG-1 only; its extension is
  `.mpg`, which a path names as the plain `Mpg` unless the stream's own container is the Video CD's.
  `Container::Svcd` is the `svcd` muxer with 2324-byte packets, for MPEG-2 only, named the same way.
  - Frames are encoded with x264, x265 or ProRes (`EncoderSettings`: codec, AVOptions, interlace coding). Colorimetry, range, chroma location, field order and PAR are always written to the bitstream and the container.
  - Interlaced frames are field-coded by x264 (interlaced DCT and motion estimation, field order flagged per frame) and ProRes. x265 codes them woven by default, with the field order flagged; `InterlaceCoding::Fields` codes each field as a half-height picture at the field rate (`FieldCoding::Pictures`: the frame is split with `Frame::split_fields`, each field flagged with its parity, and `interlace=tff|bff` added to `x265-params`). libx265 needs the fields as separate input pictures: given whole frames with `interlace=` it labels each frame a field. MKV, MP4 and MOV then report the field size with the field order tagged, which players other than FFmpeg-based ones may show as half-height pictures.
  - Each codec has a list of containers (for example ProRes → MOV/MKV/MXF, MPEG-2 → VOB/MPG/TS/MXF/MKV/M2V). Anything else is refused with the alternatives.
  - x264 at QP 0 (`EncoderSettings::x264_lossless`, High 4:4:4 Predictive) round-trips bit-exactly; a test checks 4:2:0 8-bit and 4:2:2 10-bit interlaced.
- **The Video File Output's encode** (`VideoSettings`, `VideoFileWriter`, `check_video_file`):
  - `VideoSettings` (`codec.rs`) is typed: codec, `Profile` (auto or one of the codec's), bit depth, `RateControl` (CRF, bitrate in one or two passes with an optional VBV cap, lossless), `Speed`, `Tune`, level, keyframe interval, interlace coding, ProRes qscale and quantiser matrix, and dither. `resolve(input)` picks the profile (auto: the lowest that holds the input's subsampling and depth), the coded format (R'G'B' → Y'CbCr; 4:1:1 and 3:1:1 → 4:2:2, 4:1:0 → 4:2:0; an explicit profile's subsampling; its depth, capped), the `EncoderSettings` AVOptions, and the notices describing each conversion. x264 lossless is QP 0 and always High 4:4:4 Predictive; x265 lossless is `lossless=1`. x264's `profile` is a ceiling: at `ultrafast` it writes Constrained Baseline whatever is asked.
  - `VideoFileWriter` converts each frame with `mrvs_video::digital::Converter` (`Spec::keep` with the coded colour model, subsampling and depth; chroma is resampled per field for interlaced material), then encodes. When the coded depth is below the input's, `pixfmt::export` quantises with an ordered 8×8 Bayer dither (`Plane::export_u16_dithered`; whole codes stay whole, so it never touches material already at the depth).
  - Two passes (x264, x265): the first pass's encoder runs as frames arrive, its packets dropped and its statistics in a temporary file (`stats`/`x265-stats`, with the PASS1/PASS2 flags), while `Spool` (shared with the DVD's MPEG-2 two-pass) keeps the converted frames' codes on disk. `finish` writes the file in the second pass from the spool. Temporary files (`TempFile`) are removed when the encode ends, `.mbtree`/`.cutree` included.
  - `check_video_file` checks everything without creating anything; `VideoCodec::available` tells the GUI whether an encoder exists (with how to get it).
- **Raw codecs** (`RawEncoder`, `RawDecoder`): DV, MPEG-1 and MPEG-2 packets as `[RAW-VIDEO]`, so format modules damage the real bitstream. Sequence headers stay in-band. Decoding conceals damage with FFmpeg's error concealment unless `strict` is set (and lowers that decoder's log level by 16, so its complaint about each damaged slice stays out of the user's terminal); `decode_timed` gives each picture its timestamp, to match pictures to packets when damage drops some. Two-pass encoding: `RawEncoder::with_pass` with `Pass::First` collects FFmpeg's statistics (`stats`), and `Pass::Second` codes with them (`stats_in`, set through `ffi.rs` and freed once the encoder is open). Raw packets can be muxed by the `Writer` too.
- **Reading audio into the graph** (`AudioReader`, `audio_in.rs`): decodes an audio stream with FFmpeg and does the rest in Rust, so it is bit-exact where it can be and the same everywhere: sample formats to planar `f32` (integers exactly: 24-bit audio in an `i32` fits a float's mantissa), the downmix (from FFmpeg's channel identities: fronts as they are, centre and surrounds −3 dB, LFE dropped; mono the mean of left and right, a mono stream copied to both sides), `RateConverter`, and rounding to the format's bits (16 from 16-bit, 8 from 8-bit, otherwise 24). Sample 0 is the best video stream's start, as the passthrough's `video_start`; the first frame's pts places the audio, later frames follow on. `read(start, channels)` fills the samples from `start` in order, silence where there are none. Ranged runs decode from the start of the file (cheap next to video), so a ranged render's audio is the whole render's.
- **The file sources' audio output** (`file_source::SourceAudio`, port 1 of both sources): a block for each video unit, made with `AudioBlock::new(format, k)` and filled from the reader. The digital source numbers its blocks `block_start(first, out_rate, timeline)` on (frames carry no index); the analog source gives each field the block with its `field_index`. The block rate is the video's unit rate, times source rate over timeline rate under `RateMode::Speed`, so sped-up audio keeps the source's timing for a conform. Nothing is decoded unless `connect` says the port is taken; a file without audio gives silent blocks and a notice.
- **`RateMode::Speed`** (`mrvs_video::digital::temporal`): the converter times the source at the output's rate (`RateMode::source_rate`), so output frame *m* is source frame *m* (drop/repeat's parts at equal rates, `Relabel` when nothing else changes). The `Reader` takes its range on that timeline (`Reader::set_range(range, rate)`), so a sped-up render's range is in output time.
- **The graph's audio into a file** (`audio_out.rs`, `GraphAudioTrack`): the Video File Output's audio input, written by `VideoFileWriter::create_with_audio` and `write_audio` after each frame. The codec comes from the same table as re-encoded passthrough audio (below); `check_graph_audio` refuses, before anything is written, a rate the container or codec doesn't take (MXF: 48 kHz) with what to set on the source. PCM is quantised in Rust (`round(x · 2^(bits−1))`, clipped), so 16- and 24-bit blocks come out bit-exact; a lossy codec gets frames of its frame size from a FIFO, the remainder at the end. Timestamps count samples from the first block, so a ranged render starts at 0 and the audio can't drift (a test: clicks over ten minutes at 29.97 land on their samples). The module pairs frames and blocks with `AvPair` and writes each frame and then its block, so the mux order doesn't depend on the executor; two passes spool the blocks to a temporary file beside the frames and interleave them the same way in the second pass. `output.raw_digital` keeps passthrough only (the formats' own audio comes with their issues).
- **Otherwise audio is passed through, not processed**: unwired, or with `audio = file`, the `Writer` re-reads the source file's audio and times it from the source video's start, so it stays in sync whatever the pipeline did to the frames.
  - `AudioMode::Copy`, for pipelines that keep the running time (including standards conversions that repeat or blend frames): packets are copied when the container takes the codec.
  - `AudioMode::Conform { speed, pitch }` (tests only since the graph has its own conform): an FFmpeg filter graph resamples (`asetrate`, pitch rises) or time-stretches (`atempo`, pitch kept).
  - Output timestamps count samples from the video's start, so audio can't drift. Over 10 minutes at 25 → 29.97 the worst offset is 4.7 ms for a resampling conform and 28 ms for a time-stretch; a copy is sample-exact.
  - Audio packets starting after the end of the video are dropped.
  - `AudioSource::codec` picks what a file gets: `AudioCodec::Auto` (copied when the container takes it, else the table below), `Pcm` (MKV, MOV, MXF) or `Aac` (MKV, MP4, MOV, TS). A source already in the chosen codec is copied; a container that can't take the choice is refused before anything is written.
  - `AudioWriter` writes the audio alone into a Matroska sidecar, always as a straight packet copy (whatever the codec), timed as a `Writer`'s audio is; its owner calls `write_until` with the video's end (`Writer::video_end`) as it writes. `audio_copies` tells, without creating anything, whether `AudioMode::Copy` would copy a source's audio into a container or convert it.
  - When audio must be re-encoded, each container gets what it takes:

    | Container | Audio |
    |---|---|
    | MKV, MOV | PCM, 16- or 24-bit following the source |
    | MP4 | AAC |
    | MXF | 24-bit PCM, 48 kHz |
    | DV | 16-bit PCM, 48 kHz, stereo |
    | VOB | AC-3, 48 kHz |
    | MPG, MPEG-TS | MP2 |
    | Video CD, Super Video CD | MP2, 224 kbit/s stereo, 44.1 kHz |
- **Modules** (`mrvs_io::modules`):
  - `input.digital_video` (the Digital Video Source, SPEC §2.1) decodes a file and converts it with `mrvs_video::digital::Converter`: a raster preset or custom size and rate, the colour model and subsampling, colorimetry, aspect fitting and the rate-conversion mode. Advanced parameters override what the file says about its scan, aspect and colorimetry. Every parameter defaults to `source`/pass-through, so pipeline files saved before #9 behave the same; the raster presets set 4:4:4.
  - `input.analog_video` (the Analog Video Source, SPEC §2.1) decodes a file and renders it with `mrvs_video::analog_out::AnalogRenderer`: raster, sample rate, YPbPr or RGB, sync placement, pure analog or DAC (dot-clock presets and non-idealities), bandwidths and filter shape, aspect and fit. Its units are fields (whole frames on 240p/288p/progressive HD).
  - The two file sources share their file parameters, scaling and timing options and their range-checked frame reader (`file_source`).
  - `output.video_file` (the Video File Output, SPEC §2.5) builds a `VideoSettings` from its parameters (`modules::output::settings`: codec, profile, bit depth, rate control, speed, tune, level, keyframe interval, interlace coding, ProRes qscale and matrix, dither) and encodes with a `VideoFileWriter`, created on the first frame. `configure` runs `check_video_file`, so a codec FFmpeg lacks, a profile of another codec, a tune or level the codec doesn't have, or audio the container can't take is refused before anything is written, and keeps the conversion notices for `Module::notices`. The five old presets are descriptor presets now (format 2 migration above).
  - The source's `expected_units` counts output frames at the output rate, so a render range with rate conversion keeps the running time and `AudioMode::Copy` stays in sync.
  - A render range starts at the first frame whose start time is at or after `start` and stops before `end`. The output starts the audio at that frame's source time (`AudioSource::start`), so the sync holds.
  - Reaching the start: from frame 48 on, the reader seeks (`Input::seek_to_frame`: to the keyframe before, half a frame early, then decodes and drops frames until the timestamp's frame number is the one wanted); before that, or if the container can't land exactly, it decodes from the start and skips. A test checks that both give the same frames from MKV and MP4 with long GOPs.
  - `check_encode` validates container, encoder, field coding and pixel format without creating anything; the output's `configure` uses it.
  - Path parameters list the extensions they take (`ParamKind::Path { extensions }`, empty for any; `mrvs modules` shows them), so `-o` can match files to outputs: the Video File Output's four containers, and the Raw Digital Output's `EXTENSIONS`, every extension `Container::from_path` maps to a container a raw codec goes in.
  - `output.raw_digital` (the Raw Digital Output, SPEC §2.5) muxes a format's `[RAW-VIDEO]` packets with `VideoTrack::Raw`: the container from its parameter, else the file's extension (the medium's own container when it has that extension: a (Super) Video CD's `.mpg`), else `Container::for_raw` (`check_raw` refuses one the codec can't go in). `configure` plans the audio (in the file, or a sidecar from `AudioWriter` at `sidecar_path`, the output with `.mka`), probing the source with `audio_copies` for "never converted"; the files open on the first packet. FFmpeg's `dv` muxer rebuilds each DIF frame's subcode and VAUX blocks (blocks 1–5 of each 150-block DIF sequence) and, with audio, its audio blocks; everything else, and every VOB/M2V/MKV payload, is the format's bytes. Tests: `mrvs-digital/tests/raw_output.rs` (the formats' files, damage, repackaging) and `mrvs-io/tests/raw_output.rs` (audio, through a test MPEG-2 encoder module).
- **Missing encoders** are reported as `IoError::MissingEncoder`, with how to get a GPL FFmpeg build. `mrvs info` lists them.
- **`unsafe`:** `ffmpeg-the-third` has no safe access to a few fields: frame interlace flags, chroma location, pixel-format depth, extradata and raw stream parameters. `mrvs-io/src/ffi.rs` sets them with small, commented `unsafe` functions. It also marks the owned swscale context `Send`, so a source module can move between threads. It is the only place in MRVS that allows `unsafe`; the workspace denies it everywhere else.

### Command line (`mrvs-cli`)
- `mrvs render` loads a pipeline (strictly unless `--lenient`), makes stored relative paths relative to the pipeline file, applies `--preset NODE=ID` (a descriptor preset, `Params::apply_preset`) and then `--set`, binds `-i`/`-o` to the path parameters described above, sets `--seed`, then builds with the range and runs with an `indicatif` progress bar.
  - `-i` fills the one file input (with several, it asks for `--set`).
  - `-o` can be repeated. One file and one output: bound whatever the extension (the module refuses one it can't write). `LABEL=FILE`, when the text before the first `=` names a node, goes to that node. Every other file goes to the one output still free whose `ParamKind::Path { extensions }` takes its extension, settling them in turn until none is left; a file that none or several outputs take is an error naming them (and the `-o LABEL=…` to use).
- After building, it prints every `Pipeline::notices` (from `Module::notices`: what modules convert that their parameters didn't spell out, like the Video File Output's chroma conversion) as `warning: LABEL: …`; `validate -i` prints them too and `inspect` lists them under the formats. The GUI shows them on the node.
- After building (configuring creates no files), it asks the pipeline for every file its sinks will write (`Pipeline::output_files`, from `Module::output_files`: a Video File Output's file, a Raw Digital Output's and its `.mka` sidecar when there is audio for it). It refuses to overwrite any of them without `-y` or to write over its input, lists them when done, and deletes those a failed run created or started rewriting.
- `inspect`, `validate` and `modules [--json]` read the same registry, `mrvs_frontend::registry()`.
- What the GUI also needs lives in `mrvs-frontend`: `paths` (`resolve_relative`, `find_node`, the `-i`/`-o` `Slot`s), `range` (`parse_range`) and `render` (`prepare` builds the pipeline and lists its notices, output files and those that exist; `Prepared::run` runs it with a progress callback and a cancel token and removes what a failed run wrote). `prepare` taps every audio port a sink reads and feeds a `audio_level::LevelMeter` (sample peak against full scale, samples at or over it and where, BS.1770 loudness from `mrvs_dsp::loudness`, and the `Module::audio_limits` of the tapped node's output and the inputs it feeds: a deck's MOL); `Rendered::audio_lines` gives one line per port with a verdict (clips, too hot for the tape, hot, quiet, fine), which `mrvs render` prints after the summary and the GUI's render dialog colours. Analog audio reads against the alignment's full scale (EBU R68 unless the stream carries another), labelled in dBu. The CLI keeps only its flags' semantics (`--preset`, `--set`, binding `-i`/`-o`) and the progress bar.
- Runtime errors exit with code 1; argument errors with code 2.

### GUI (`mrvs-gui`)
- **eframe on wgpu** (Wayland and X11 on Linux, Windows), **`egui-snarl`** for the node editor, **`rfd`** for the
  system file dialogs. The crate is a library (everything testable without a window) and a thin binary.
- **The document** (`document.rs`) is a `Graph`, the file it came from, the graph as last saved (dirty is "differs
  from it") and an undo history. Every edit goes through it: adding a node (defaults, a label unique in the graph,
  numbered from the type's name), renaming (empty or taken labels are refused: labels name nodes on the command
  line), connecting (`Graph::check_edge` for ports and signal kinds, plus a loop check; a refused connection changes
  nothing and returns the `GraphError` text, which the GUI shows; a new connection into a used input replaces the
  old one), parameters, presets (`Params::apply_preset`; the panel names the preset whose values the node has, else
  "Custom") and resets. Saving writes `file::save(graph)` through a temporary file, so the GUI writes exactly what
  `mrvs render` reads; stored paths stay as written and are resolved against the file only when rendering.
- **Undo** (`history.rs`) keeps snapshots of the whole graph (it is `Clone + PartialEq`; up to 200). The app commits
  at the end of a frame when nothing is being dragged, pressed or typed, so a slider drag or a node move is one step.
- **The node editor** (`graph_view.rs`) is a view: the graph is the source of truth. Each frame the snarl is brought
  in line with it (nodes added or removed, positions and connections changed by undo, open or the panels), shown,
  and node moves are copied back into `Node::position` (stored under `gui` in the file). Ports come from
  instantiating each node's module (factories are cheap), cached until its parameters change. Pins are coloured
  and shaped by kind: `[DIGITAL-VIDEO]` blue squares, `[ANALOG-VIDEO]` orange circles, `[RAW-VIDEO]` green triangles. The
  background menu adds modules by category; dropping a wire on the background offers the types with a matching
  port and connects the new node. Opening a pipeline fits the view to it, and until the view is panned or zoomed it
  is fitted again whenever the editor's area changes (window or panel resized). The parameter panel is capped at
  half the room beside the palette, and long option labels are cut short, so it can't squeeze out the editor.
  **Selection** is the view's own, since
  egui-snarl 0.12 selects only on Shift+click or with a rubber band: a press on a node (hit-tested in
  `final_node_rect`, through the editor layer's pan and zoom; the last hit is the topmost) selects it, Shift adds or
  removes it, a press on the background clears it, and a rubber band's result is taken over. Selected nodes get a
  selection-coloured frame; snarl's own highlight is turned off. A new node from the palette is selected.
  Nodes use snarl's *sandwich* layout (inputs, body, outputs, stacked), so what they show makes them taller rather
  than wider. **What a node shows**: next to each port, the format the live check negotiated on it
  (`SignalFormat::short`: `625 PAL composite`, `720×480 59.94i 4:4:4 10-bit`; in full on hover); in the body, its
  key modes' values (`SP (standard play) · Consumer …`), wrapped at 200 px; and on each analog connection, its
  signal form (composite, S-Video, YPbPr, RGB, RF) in a label at the middle of the wire. egui-snarl 0.12 never
  calls its wire-widget hook, so the labels are painted on the editor's layer after it, from the node rects and pin
  rows the viewer records as it draws. View → *Port formats* and *Connection signal forms* turn them off. The
  automatic layout's columns are 360 apart and rows 200, room for the wider nodes and the labels between them.
- **The palette** lists `Registry::iter()` by `Category`, filtered by every word of the search (name, id,
  category, description). **The parameter panel** is generated from the `ParamSpec`s: groups in declaration order,
  `advanced` ones under a disclosure, sliders with the unit (logarithmic over two decades or more), option lists by
  label, a text field and random button for seeds, a text field and file dialog for paths (filtered by
  `extensions`, open or save by `PathRole`), and a reset button on every row. With the hints: parameters that
  don't apply aren't shown (their values stay) and options that don't apply aren't listed (a current one that
  doesn't, from a file written elsewhere, is marked with the condition); a special value shows as its meaning in
  the value box (`auto`, which can also be typed); a line under the editor gives the typical range (in the warning
  colour, with a tooltip, outside it) and what the special value means; the guide's anchors are ticks under the
  slider (where the slider puts their values; hover for the text, click to set it, the current value's anchor
  strong); the name's tooltip gives the description, what it looks like, its cause, the value guide and what each
  preset sets it to; the preset menu shows each preset's description on hover. A node with macros has a
  Simple/Detailed switch (its state is the panel's, not the file's; the default is View → Simple Mode, kept with
  the settings): Simple shows the key modes and each macro as eight selectable level buttons, the current level's
  label and text (or Custom), each level's text on hover; `Document::apply_macro` sets one as one undo step. When an edit (a value, a reset, a preset) makes an option of the node stop applying (an H.264 profile
  after switching to ProRes), `Document` puts it back with `Params::fix_options` in the same undo step and the
  status bar says what changed and why. A **Signals** section lists the node's ports with their formats in full.
- **Files:** New, Open, Open Recent (ten, kept with eframe's persistence), the built-in examples (`include_str!` of
  `examples/`, a test keeps the list complete; they open untitled), Save and Save As. A file named on the command
  line is made absolute against the working directory; if it isn't there but its name is an example's
  (`examples/vhs-sp-x264.json` from another directory), the built-in example opens, with a message saying so. A
  file that can't be opened is reported in a dialog with its full path. Replacing or closing a
  document with unsaved changes asks first. A file that fails only on parameters is offered a lenient load, with
  the ignored parameters listed.
- **Rendering** (`render.rs`, `render_dialog.rs`) is `mrvs_frontend::render`, the code behind `mrvs render`, on
  the document's graph with relative paths resolved against the document's folder (an unsaved one: the working
  folder), as `mrvs render` resolves them against the file. `prepare` builds it on the UI thread (it creates no
  files) so its notices and the files it would overwrite are known first; overwriting asks. `RenderJob` runs
  `Prepared::run` on its own thread: progress goes through the `ProgressFn` into a mutex the window reads each
  frame (the callback asks for a repaint), Cancel sets the `CancelToken`, and the result is `Rendered::summary` or
  the error with `Failed::cleanup_messages`. Dropping a job cancels it and waits, so quitting mid-render (which
  asks first) leaves no partial file. The window isn't modal: the render works on a copy, so editing goes on. Its
  file fields and seed edit the document (undoable, saved); range and threads are the render's own, as they are
  options of `mrvs render`. The acceptance test (`tests/render.rs`) builds a pipeline through `Document`, saves
  it, and checks that the GUI's render and a render of the saved file the way `mrvs render` does it decode to the
  same frames (and that another seed changes them).
- **Module cost:** the render window's *Details* (collapsed) is `cost::cost_table` over `RenderJob::costs`, live
  during the render and kept after it: each module's units, busy time, share of the modules' time (a bar) and time
  per unit, the most expensive first and named as the bottleneck. The times overlap (modules run at once, and each
  call's time includes the threads it fans out to), so the shares say what limits the render, not what it adds up to.
- **The preview** (`mrvs_frontend::preview`, GUI-free; `preview_panel.rs` draws it) is a bottom panel under the
  editor (View → *Preview*). It shows the selected node (📌 pins it; the node gets a 👁), a sink at its input, an
  output port of the node's choosing. Each frame the panel calls `Preview::update(graph, target, audio, quality,
  frame)`, `audio` being the ports to meter (`Target::audio_of`: the node's audio outputs, a sink's audio inputs):
  - *What runs:* the graph as a render sees it, through `Graph::build_tapped`, so only what the target depends on
    runs and no output writes. An `[ANALOG-VIDEO]` target gets a default ADC ("Preview ADC") for its picture, and its
    raw fields are kept for the scopes. `[RAW-VIDEO]` has no picture and says to preview the node that decodes it.
  - *Audio (#228):* the metered ports are tapped too, their blocks cached under the frame they go with (block index
    × frame rate / block rate); if one won't build, the picture runs without them. `Preview::audio(frame)` gives an
    `AudioView` per port (the frame's blocks and up to 400 ms before them), and `AudioView::reading(limits)` the
    meter (`audio_level::Reading`: per channel peak, hold and samples over full scale, momentary loudness, limits).
    The limits come from the live check's full build (`Checked::audio_limits`), as the preview's is pruned. An audio
    port as the target has no picture: a frame is a block, and the panel draws its waveform (`audio_meters.rs`).
  - *Where:* a run starts a frame before the one wanted (`PREROLL_FRAMES`), as a render range, so the frame is the
    whole render's (ranges keep absolute numbers); it stops four frames past it (`LOOKAHEAD_FRAMES`) and carries on
    when the playhead moves into that, so stepping forward doesn't restart it. The frame rate for the range comes
    from the last run, or a first build without a range.
  - *When:* the cache (frames as RGBA, by number, up to 512 MB, dropping the furthest from the playhead) belongs to
    a `Key`: the type, parameters and connections of the nodes upstream of the target, the seed, the target and the
    quality. Moving a node, renaming it or changing anything downstream keeps it; anything else drops it, cancels
    the run and starts another once the graph has been still for 100 ms (`DEBOUNCE`). Until then the old picture
    stays, dimmed, under "Updating…".
  - *The panel:* the picture letterboxed to its display aspect (from the PAR), as a frame or, with *Fields*, one
    field line-doubled; a timeline (slider with the cached frames under it, ⏮ ◀ ▶ ⏭, timecode, frame and field);
    ← → a frame, Shift+← → a field, Home and End; Full or Fast quality; "Updated in …", and a *Cost* menu with the
    run's `cost_table`.
  - *The scopes* (`mrvs_frontend::scope`, GUI-free; `scopes.rs` draws them in a resizable column on the panel's
    right): `waveform`, `vectorscope` and `raster` take the shown frame (`Source::Frame`, read through the same
    `Pixels` as the picture) or the target's raw fields (`Source::Fields`), and return a `Trace` (a 2D histogram,
    shown on a log scale) or an RGBA image, with the graticule and targets in the image's coordinates for the
    painter. They run on the UI thread, in parallel over lines, only when the frame, field or settings change (the
    panel memoises each by key). The analog vectorscope demodulates against `ColorSystem::subcarrier_phase_at`,
    fits each line's burst phase over the middle half of the burst and rotates the line to the nominal angle,
    low-passes over one subcarrier cycle and divides by the black-to-white span, as the encoder scales U and V.
    `frame_line_of_row` / `row_of_frame_line` map the Preview ADC's rows to frame lines for line select.
  - *A/B:* a second `Preview` for B, updated with A's frame and quality, with its own texture; the wipe clips A and
    B to either side of the split, both fitted to A's rectangle.
  - *The target:* the acceptance test (`tests/preview.rs`, NTSC test pattern → composite → VHS → ADC, preview 5 s
    in, the tape's noise changed a little either side of the format's through `Document`) times a change to the new
    frame, debounce and build included, and checks Fast quality's is under a second. In a release build on a
    20-thread machine: a VHS deck as it comes, about 0.6 s Fast and 1.0 to 1.1 s Full; a worn EP tape dubbed once,
    about 0.7 s Fast and 1.3 to 1.4 s Full. More noise is slower (the non-linear de-emphasis solves more samples by
    bisection): at three times the format's, the dub takes about 1.5 s Fast and 3 s Full. Most of the time is the
    deck's playback (de-emphasis and FM demodulation run down the field, one sample after another), then the
    source and the ADC.
- **The live check** (`live_check.rs`): when the structural check (`Graph::check`, every frame, cheap) passes,
  the graph as a render would see it is built on a background thread, 300 ms after it last changed, with a fresh
  registry. Building opens the inputs but creates no files, so it finds what only the modules know (an input or
  output not set or unreadable, a codec the linked FFmpeg lacks) and collects `Pipeline::notices` by node. A
  node with notices gets a ⚠ (the notices on hover) and a warning-coloured frame; the status bar counts them, or
  shows the build error, which also disables Render. Results are kept with the graph they are for: a stale one
  still marks the nodes (no flicker) but doesn't count as ready.
- **Options this build can't use** come from `mrvs_frontend::option_unavailable(type, param, option)`: today the
  Video File Output's codecs, through `mrvs_io::modules::output::codec_for` and `VideoCodec::available`, asked of
  FFmpeg once per codec. The parameter panel greys them out with the reason, and marks a current value that is
  one of them (a file from a machine whose FFmpeg has x264).

## 4. Shared engines

The formats share a few engines. Each format module is mostly a parameter set (carriers, deviation, bandwidths,
emphasis, track model) for one of them.

| Engine | Used by | Signal path |
|---|---|---|
| **Colour-under (heterodyne)** (`mrvs_tape::colour_under`; VHS, S-VHS, Video8, Hi8, Betamax, ED Beta, U-matic so far) | VHS, S-VHS, Betamax, Video8, Hi8, U-Matic, Philips VCR, Video 2000 | Y/C split → luma pre-emphasis → FM modulation → chroma heterodyned down to the format's colour-under frequency, with a per-line phase-shift or phase-inversion pattern → tape channel (head gap and spacing loss, noise, azimuth crosstalk, dropouts, timebase error, tracking) → playback: FM demodulation, de-emphasis, chroma heterodyned back up with a crosstalk-cancelling comb, head-switch point, optional NR, sharpening and DOC |
| **Component (CTDM)** | Betacam, Betacam SP | Y track by FM. R-Y and B-Y are time-compressed 2:1, multiplexed on a second track by FM, then expanded on playback |
| **Direct FM** (`mrvs_tape::direct_fm`; the engine so far, no format yet) | LaserDisc, 1-inch A/B/C, Quadruplex | The whole composite signal is frequency-modulated. Segmented formats add per-head gain, frequency response and timing differences (banding) |
| **MPEG-family digital** (`mrvs_digital::mpeg`; DVD, VCD, SVCD and HDV so far) | DVD, VCD, SVCD, HDV, IMX, Betacam SX, XDCAM, XDCAM EX, D-VHS | FFmpeg `mpeg2video` or `mpeg1video` under the format's rules (rate control, VBV, GOP, two passes, soft pulldown) → damage in the medium's real unit (DVD and CD: sectors on the CLV spiral, scratches, rot, RS-PC blocks or CIRC; HDV: the transport stream's packets in sync blocks along DV tracks, DV's bursts and clogs, a 16-track outer code) → FFmpeg decode with error concealment, pictures matched by timestamp, damaged ones decoded through or frozen |
| **DV-family digital** (`mrvs_digital::dv`) | miniDV, Digital8, DVCAM, DVCPRO, DVCPRO50, DVCPRO HD | FFmpeg `dvvideo` → DIF-block damage (bursts along tracks, C2 correction, head clogs) → MRVS's own concealment on the DIF stream (lost video segments replaced by the previous frame's, flagged in STA, as decks do) → FFmpeg decode |
| **Generic intra-DCT** | Digital Betacam, HDCAM, HDCAM SR | An MRVS codec: 8×8 DCT, frame/field adaptive, fixed bit budget per segment, with each format's raster, subsampling, bit depth and compression ratio |

## 5. Licensing

- **MRVS is licensed under GPL-3.0** (see `LICENSE`).
- Releases bundle a **GPL build of FFmpeg** that includes `libx264` and `libx265`. On Windows that is BtbN's `gpl-shared` build. On Fedora, the default `ffmpeg-free` package has no x264/x265, so developers need RPM Fusion's `ffmpeg`.
- vhs-decode and ld-decode are GPL-3.0, so code from them may be adapted if credited, though they are mainly used as references for parameters and behaviour.
- ntsc-rs is MIT, ISC or Apache-2.0, which is compatible with GPL-3.0.

## 6. References

**Standards:** ITU-R BT.470 and BT.1700 (analog TV systems and composite), BT.1701 (radiated signals), BT.601, BT.709, SMPTE 170M (NTSC),
SMPTE 244M and EBU Tech 3280 (4fsc composite digital, for the TBC's codes),
IEC 60774 (VHS), IEC 60843 (8 mm), IEC 61834 (DV), SMPTE 314M (DV25/DV50), SMPTE 370M (DVCPRO HD), SMPTE 356M
(D-10/IMX), SMPTE 367M (HDCAM/D-11), ISO/IEC 11172-2 (MPEG-1), ISO/IEC 13818-2 (MPEG-2), DVD-Video Book, VCD
White Book, IEC 62107 (SVCD).

**Projects:**
- [ld-decode](https://github.com/happycube/ld-decode): LaserDisc RF decoding and ld-analyse. Its chroma decoders,
  Transform PAL among them, are now maintained in [decode-orc](https://github.com/simoninns/decode-orc); MRVS's
  Transform PAL is adapted from them.
- [vhs-decode](https://github.com/oyvindln/vhs-decode): RF parameters for the tape formats (see its [Tape Format Support List](https://github.com/oyvindln/vhs-decode/wiki/Tape-Format-Support-List)). Its real RF captures can be compared against MRVS output.
- [ntsc-rs](https://github.com/ntsc-rs/ntsc-rs) and composite-video-simulator: prior art for effect-style VHS and NTSC simulation.

**Measurement standards** (used by `mrvs-measure`; see "Validation" in §3): ITU-T J.61 / CCIR Rec. 567
(unified noise weighting), NTC-7 (525 multiburst and test signals), SMPTE EG 1 (colour bars); IEC 61672-1
(A-weighting), ITU-R BS.468-4 (noise weighting and quasi-peak meter), AES17 (measurement band, THD+N),
IEC 60386 (wow and flutter).
