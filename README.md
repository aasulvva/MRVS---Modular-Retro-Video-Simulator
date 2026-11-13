# MRVS: Modular Retro Video Simulator

MRVS simulates old video technology (analog signals, VHS and other tape formats, LaserDisc and DVD, DV and broadcast
digital formats, and period cameras) by chaining modules into a pipeline. It models the real systems (carriers,
bandwidths, colour-under, codecs and their failure modes) to reproduce their look, rather than applying a generic
"retro" filter. It is a tool for video nerds who think old video tech is neat.

Pipelines are built in a node-graph GUI and can be rendered from the command line. MRVS targets Windows and Linux.

> **Status:** early development. The workspace skeleton exists; modules are being built in the order in the
> [issue tracker](https://github.com/aasulvva/MRVS---Modular-Retro-Video-Simulator/milestones).

## Documentation

- [Specification](docs/SPEC.md): signal types, modules and supported formats
- [Architecture](docs/ARCHITECTURE.md): stack, signal model, shared engines and references
- [Development setup](docs/DEVELOPMENT.md): toolchain, FFmpeg and everyday commands

## Quick start

With Rust, libclang and FFmpeg 8.1 development files installed (see [DEVELOPMENT.md](docs/DEVELOPMENT.md)):

```bash
cargo run -p mrvs-cli -- info
```

## Licence

MRVS is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
