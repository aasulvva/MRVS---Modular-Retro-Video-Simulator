# Development setup

MRVS is a Rust workspace that links against the FFmpeg 8.1 libraries. You need:

- **Rust** stable, installed with rustup. `rust-toolchain.toml` selects the channel and installs rustfmt and clippy.
- **FFmpeg 8.1 development files**, from a **GPL** build that includes `libx264` and `libx265`.
- **libclang**, which `ffmpeg-sys-the-third` uses through bindgen to generate the FFmpeg bindings.
- **pkg-config**, used on Linux to find FFmpeg.

## Fedora

Fedora's own `ffmpeg-free` package has no x264 or x265, so use the [RPM Fusion](https://rpmfusion.org/Configuration) build:

```bash
# If ffmpeg-free is installed, swap it for RPM Fusion's full build first:
sudo dnf swap ffmpeg-free ffmpeg --allowerasing

sudo dnf install ffmpeg-devel clang-devel pkgconf-pkg-config rustup
rustup-init -y --profile minimal
```

## Debian / Ubuntu

```bash
sudo apt install libavcodec-dev libavformat-dev libavutil-dev libavfilter-dev \
  libavdevice-dev libswscale-dev libswresample-dev libclang-dev pkg-config
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

If your distribution's FFmpeg is older than 8.1, or was built without x264/x265, use a prebuilt one instead. Download `ffmpeg-n8.1-…-linux64-gpl-shared-8.1.tar.xz` from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases), extract it, then:

```bash
export FFMPEG_DIR=/path/to/ffmpeg-n8.1-…-linux64-gpl-shared-8.1
export PKG_CONFIG_PATH=$FFMPEG_DIR/lib/pkgconfig
export LD_LIBRARY_PATH=$FFMPEG_DIR/lib
```

## Windows

1. Install [rustup](https://rustup.rs) (MSVC toolchain, with the Visual Studio C++ Build Tools).
2. Install LLVM for libclang: `winget install LLVM.LLVM`.
3. Download `ffmpeg-n8.1-…-win64-gpl-shared-8.1.zip` from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases) and extract it.
4. Set the environment variables (PowerShell, current session):

   ```powershell
   $env:FFMPEG_DIR = "C:\path\to\ffmpeg-n8.1-…-win64-gpl-shared-8.1"
   $env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
   $env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"   # so the FFmpeg DLLs are found at run time
   ```

CI uses the same BtbN builds, pinned in `.github/workflows/ci.yml`.

## Everyday commands

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo bench -p mrvs-dsp            # DSP throughput (FIR, resampler, FM) at 54 MS/s

cargo run -p mrvs-cli -- info     # linked FFmpeg version, licence and required encoders
cargo run -p mrvs-cli -- render examples/lossless-x264.json -i clip.mov -o /tmp/out.mkv --range 0:10
cargo run -p mrvs-cli -- modules  # module types and their parameters
cargo run -p mrvs-gui             # GUI; optionally with a pipeline file to open
```

`mrvs info` exits with an error if an encoder MRVS needs is missing. That is the quickest way to check an FFmpeg install.

## GUI

`mrvs-gui` (eframe and egui on wgpu, `egui-snarl` for the node editor) needs Rust 1.95 or newer (its own
`rust-version`; the rest of the workspace builds with 1.88). It needs no extra build packages. At run time it needs a
Vulkan, Metal, DX12 or OpenGL driver for wgpu, and on Linux a Wayland or X11 session (it picks Wayland when
`WAYLAND_DISPLAY` is set; run it with `WAYLAND_DISPLAY=` to try X11) and `xdg-desktop-portal` for the file dialogs.

`MRVS_GUI_SCREENSHOT=out.png cargo run -p mrvs-gui pipeline.json` opens the pipeline, saves the window as a PNG and
quits; add `MRVS_GUI_SHOW=LABEL` to select that node first, which shows its parameters. Use it for documentation
screenshots and to check the GUI starts.

`crates/mrvs-gui/tests/app.rs` drives the real app without a window (`egui_kittest`): it clicks nodes, menus and
widgets, renders from the render window and waits for the live check, and checks the document. Accesskit gives a
label's text as its `value`, and reports the node editor's widgets in graph coordinates (the tests map them through
the editor layer's transform).

## Parameter hints

A new parameter gets its hints where it is declared (see ARCHITECTURE, "Parameter hints"): `only_when` if it only
matters with some value of another parameter, `option_only_when` for options that need one, `special` if a value
means something of its own (most `0: …` in descriptions), `typical` for the range real equipment covers, and `key`
for the few that say what the node is doing. Registering checks them, and
`cargo test -p mrvs-frontend --test hints` checks that every example only uses values that apply; `mrvs modules`
lists them.
`crates/mrvs-gui/tests/render.rs` is the acceptance test: a pipeline built in the GUI renders the same as
`mrvs render` renders its file. Cargo runs it in `crates/mrvs-gui`, not the repository root, which is also how it
checks that a relative `examples/…` argument still opens.

`crates/mrvs-gui/tests/preview.rs` is the preview's: it times a parameter change to the new preview frame on a
480i VHS pipeline, and checks the time only in a release build (a debug build just reports it). Run it with

```bash
cargo test --release -p mrvs-gui --test preview -- --nocapture
```

to see the times for a deck as it comes and a worn dub, in Full and Fast quality, and each module's share. Run it on
an otherwise idle machine: it measures wall time.

## Pipeline file format

The schema in `docs/schema/` is generated from the serde types in `crates/mrvs-core/src/file/mod.rs`, and a test fails if it is stale. To regenerate it:

```bash
MRVS_UPDATE_SCHEMA=1 cargo test -p mrvs-core --lib schema
```

To change the format:
1. Append a migration from the current version to `MIGRATIONS` in `crates/mrvs-core/src/file/migrate.rs`. This bumps `FORMAT_VERSION`.
2. Update the serde types.
3. Regenerate the schema as `pipeline-vN.schema.json`. Keep the old schema files.
4. Add a `tests/fixtures/pipeline-vN.json` fixture. Never edit or delete old fixtures: they prove old files still load.

## Example pipelines

`examples/*.json` are rendered by the CLI tests (`crates/mrvs-cli/tests/cli.rs`) on every CI run. When a module
gains parameters, re-save them canonically with `MRVS_UPDATE_EXAMPLES=1 cargo test -p mrvs-cli --test cli`.

## Golden snapshots

Golden tests compare output with reference PNGs in each crate's `tests/golden/`, within a perceptual tolerance.
When one fails, the actual image and an amplified difference are written to `target/golden/`, and the failure
message names them. They are 16-bit greyscale, so any image viewer opens them. After a deliberate change, rewrite
the references and review them before committing:

```bash
MRVS_UPDATE_GOLDEN=1 cargo test -p mrvs-video --test golden
```

The pattern generators have a bit-exact checksum (`generator_checksum` in `crates/mrvs-video/tests/analog.rs`), and so do
the digital converter (`deterministic_checksum` in `crates/mrvs-video/src/digital/convert.rs`), the analog
output (`deterministic_checksum` in `crates/mrvs-video/tests/analog_out.rs`), the composite encoder
(`deterministic_checksum` in `crates/mrvs-video/tests/composite.rs`), the decoder (`deterministic_checksum` and
`transform_checksum` in `crates/mrvs-video/tests/decode.rs`), the component link (`deterministic_checksum` in
`crates/mrvs-video/tests/component.rs`), the motion-compensated standards converter (`deterministic_checksum`
in `crates/mrvs-video/tests/standards.rs`) and the analog standards converter (`deterministic_checksum` and
`optical_checksum` in `crates/mrvs-video/tests/analog_standards.rs`), the colour-under engine
(`deterministic_checksum` in `crates/mrvs-tape/tests/colour_under.rs`) and the tape deck with its impairments and
generations (`deterministic_checksum` in `crates/mrvs-tape/tests/deck.rs`), MESECAM (`mesecam_checksum` in
`crates/mrvs-tape/tests/vhs.rs`) S-VHS (`deterministic_checksum` in `crates/mrvs-tape/tests/svhs.rs`), Video8 and Hi8
(`deterministic_checksums` in `crates/mrvs-tape/tests/eight_mm.rs`), Betamax, ED Beta and U-matic (`deterministic_checksums` in
`crates/mrvs-tape/tests/betamax.rs`, `crates/mrvs-tape/tests/ed_beta.rs` and `crates/mrvs-tape/tests/umatic.rs`), the direct-FM engine (`deterministic_checksum` and `segmented_checksum` in `crates/mrvs-tape/tests/direct_fm.rs`), the DV tape's damage (`the_damage_is_locked` in
`crates/mrvs-digital/tests/damage.rs`) and the DVD's (`the_damage_is_locked` in `crates/mrvs-digital/tests/disc.rs`).
A change to their output means updating them too: the tests print the new value.

## Releasing

Pushing a `vX.Y.Z` tag runs `.github/workflows/release.yml`: it builds the Windows zip
(`packaging/package-windows.ps1`) and the Linux tarball and AppImage (`packaging/package-linux.sh`), runs each on a
runner with no FFmpeg (`mrvs info`, a render of `examples/bars-x264.json`) and drafts a GitHub release with them and
`SHA256SUMS`. Pull requests that touch packaging run the same workflow without the release.

1. Set `version` in the root `Cargo.toml` and run `cargo check` to update `Cargo.lock`; merge that to `main`.
2. `git tag vX.Y.Z && git push origin vX.Y.Z` (the workflow fails if the tag and `Cargo.toml` disagree).
3. Review the draft release, try the artifacts, publish it.

The packaging scripts also run locally, with `cargo-about` (`cargo install cargo-about --features cli`) and the BtbN
FFmpeg build that CI uses: set `FFMPEG_DIR`, `FFMPEG_RELEASE` and `FFMPEG_BUILD` as `.github/actions/install-ffmpeg`
does, then `packaging/package-linux.sh dist`. They build into `target/dist`.

The pinned FFmpeg build is the `release` and `build` defaults in `.github/actions/install-ffmpeg/action.yml`, used by
CI and releases alike; bump it together with `ffmpeg-the-third`. The window and AppImage icon is
`packaging/icons/mrvs.png` (`packaging/icons/make_icon.py` draws it). Rust crates' licences come from `cargo-about`
(`about.toml`): keep its `accepted` list in step with `deny.toml`.

## Layout

```
crates/
  mrvs-core      signal types, standards tables, module trait, graph executor, parameters
  mrvs-dsp       filters, resampling, FM mod/demod, noise, delay lines
  mrvs-video     colour maths, test patterns, composite/S-Video/component/SECAM/RF encoders and decoders
  mrvs-measure   measurements, response harness, golden snapshots (dev-dependency)
  mrvs-io        FFmpeg decode/encode/mux, audio pass-through
  mrvs-tape      analog tape engines and format parameter sets
  mrvs-digital   digital format modules, damage and concealment
  mrvs-camera    camera simulation
  mrvs-frontend  what the CLI and GUI share: the module registry, pipeline paths, render ranges, rendering
  mrvs-cli       `mrvs` binary
  mrvs-gui       `mrvs-gui` binary (and a library, for its tests)
```

See [SPEC.md](SPEC.md) for what MRVS does and [ARCHITECTURE.md](ARCHITECTURE.md) for how it is built.
