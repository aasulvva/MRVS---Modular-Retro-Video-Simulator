# Example pipelines

Pipelines as the GUI saves them, with empty file paths so `-i` and `-o` fill them in. Each one is a
Digital Video Source feeding a Video File Output; they differ in the output preset.

| File | Output | Input it needs |
|---|---|---|
| `archive-prores.json` | ProRes 422 HQ in MOV | Y'CbCr 4:2:2 (10-bit coded) |
| `lossless-x264.json` | Lossless H.264 (x264 QP 0) in MKV | anything |
| `web-x264.json` | H.264 High, CRF 20, 8-bit, in MP4 | Y'CbCr 4:2:0 |

The minimal output module doesn't convert chroma yet (that comes with the full Video File Output),
so the archive and web presets refuse other subsamplings with a message saying so.

```bash
mrvs render examples/web-x264.json -i tape.mov -o tape-web.mp4
mrvs render examples/lossless-x264.json -i tape.mov -o part.mkv --range 1:00..1:30
mrvs render examples/web-x264.json -i tape.mov -o tape.mkv --set Output.preset=small
mrvs inspect examples/archive-prores.json -i tape.mov     # nodes, parameters, negotiated formats
```

The integration tests in `crates/mrvs-cli/tests/cli.rs` render every file here, and check that each
is saved canonically (`MRVS_UPDATE_EXAMPLES=1 cargo test -p mrvs-cli --test cli` rewrites them).
