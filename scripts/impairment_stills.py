#!/usr/bin/env python3
"""Renders the impairment guide's stills (docs/impairments/), or contact sheets of every value
in each parameter's guide, for checking the guide's words against the pictures.

Each damage parameter is rendered on a 576i test picture (FFmpeg's testsrc2 and Mandelbrot set side
by side) through its module
and an ADC, everything else at the module's defaults, and one frame is kept as a JPEG: the one
most unlike the same frame at the parameter's default, so an effect that comes and goes shows.

    python3 scripts/impairment_stills.py                # docs/impairments/*.jpg, one per parameter,
                                                        # and their settings in stills.json
    python3 scripts/impairment_stills.py --sheets DIR   # DIR/<module>-<param>.jpg: every guide value
    python3 scripts/impairment_stills.py --only format.vhs.clog

Then `mrvs guide --stills docs/impairments > docs/IMPAIRMENTS.md` writes the guide with them.
Needs ffmpeg and a release build of the CLI (cargo build --release -p mrvs-cli). It takes a while:
each render is a fraction of a second of video through the whole simulation.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STILLS = os.path.join(ROOT, "docs", "impairments")

# The pipelines: a chain of (type, label, params) from the source to the ADC. `digital` chains
# start from the digital source and have no ADC.
ANALOG_SOURCE = ("input.analog_video", "Source", {"raster": "576i", "form": "ypbpr"})
DIGITAL_SOURCE = ("input.digital_video", "Source", {})
ADC = ("convert.adc", "ADC", {})
PAL = ("signal.composite", "Encoder", {"system": "pal"})
PAL_Y_C = ("signal.svideo", "Encoder", {"system": "pal"})


def chain_for(type_id):
    """The chain that shows `type_id`'s parameters, and the label of the node they're on."""
    if type_id in ("format.vhs", "format.video8", "format.betamax", "format.umatic"):
        return [ANALOG_SOURCE, PAL, (type_id, "Module", {}), ADC], "Module"
    if type_id in ("format.svhs", "format.hi8"):
        return [ANALOG_SOURCE, PAL_Y_C, (type_id, "Module", {}), ADC], "Module"
    if type_id == "format.ed_beta":
        # ED Beta was NTSC only: on the PAL picture it's a hypothetical.
        module = (type_id, "Module", {"hypothetical": True})
        return [ANALOG_SOURCE, PAL_Y_C, module, ADC], "Module"
    if type_id in (
        "format.minidv",
        "format.digital8",
        "format.dvcam",
        "format.dvcpro",
        "format.dvcpro50",
        "format.dvcpro_hd",
        "format.dvd",
        "format.vcd",
        "format.svcd",
        "format.hdv",
    ):
        return [DIGITAL_SOURCE, (type_id, "Module", {})], "Module"
    if type_id == "signal.rf":
        return [ANALOG_SOURCE, PAL, (type_id, "Module", {}), ADC], "Module"
    if type_id in ("signal.composite", "signal.svideo"):
        return [ANALOG_SOURCE, (type_id, "Module", {"system": "pal"}), ADC], "Module"
    if type_id in ("signal.ypbpr", "signal.rgb"):
        return [ANALOG_SOURCE, (type_id, "Module", {}), ADC], "Module"
    if type_id == "convert.adc":
        # The receiver: an RF signal, weak enough that its settings show.
        rf = ("signal.rf", "RF", {"strength_dbuv": 40.0})
        return [ANALOG_SOURCE, PAL, rf, ADC], "ADC"
    return None, None


# What a still needs beyond the parameter: other settings that make it apply or show, and
# the value (by default the guide's value farthest from the default, the most telling).
STILL = {
    # Those whose default means "none": the worst value.
    "signal.composite.snr_db": {"value": 30.0},
    "signal.composite.luma_bandwidth": {"value": 2.0},
    "signal.ypbpr.snr_db": {"value": 35.0},
    "convert.adc.killer_noise": {"value": 20.0},
    "signal.ypbpr.y_bandwidth": {"value": 1.5},
    "signal.ypbpr.pb_bandwidth": {"value": 1.5},
    "signal.rf.impulse_rate_hz": {"value": 2000.0, "also": {"impulse_dbuv": 75.0}},
    # The dropout compensator off, so the dropouts show (it hides them well on vertical bars).
    "format.vhs.dropouts": {"also": {"doc": "off"}},
    "format.vhs.clog": {"value": 0.7},
    "format.vhs.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.vhs.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.vhs.tracking_slant": {"value": 1.0},
    "format.svhs.dropouts": {"also": {"doc": "off"}},
    "format.svhs.clog": {"value": 0.7},
    "format.svhs.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.svhs.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.svhs.tracking_slant": {"value": 1.0},
    "format.video8.dropouts": {"also": {"doc": "off"}},
    "format.video8.clog": {"value": 0.7},
    "format.video8.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.video8.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.video8.tracking_slant": {"value": 1.0},
    "format.hi8.dropouts": {"also": {"doc": "off"}},
    "format.hi8.clog": {"value": 0.7},
    "format.hi8.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.hi8.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.hi8.tracking_slant": {"value": 1.0},
    "format.betamax.dropouts": {"also": {"doc": "off"}},
    "format.betamax.clog": {"value": 0.7},
    "format.betamax.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.betamax.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.betamax.tracking_slant": {"value": 1.0},
    "format.betamax.afm": {"also": {"hifi": True}},
    "format.ed_beta.dropouts": {"also": {"doc": "off"}},
    "format.ed_beta.clog": {"value": 0.7},
    "format.ed_beta.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.ed_beta.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.ed_beta.tracking_slant": {"value": 1.0},
    "format.umatic.dropouts": {"also": {"doc": "off"}},
    "format.umatic.clog": {"value": 0.7},
    "format.umatic.edge_damage": {"also": {"dropouts": 10.0, "doc": "off"}},
    "format.umatic.dropout_length": {"also": {"dropouts": 30.0, "doc": "off"}},
    "format.umatic.tracking_slant": {"value": 1.0},
    # Grey concealment, so the lost blocks show on a still picture (the previous frame's hide
    # them there).
    "format.minidv.errors": {"also": {"concealment": "grey"}},
    "format.minidv.burst_length": {"also": {"concealment": "grey", "errors": 20.0}},
    "format.minidv.clog": {"also": {"concealment": "grey"}},
    "format.digital8.clog_both": {"also": {"clog": 0.5}},
    "signal.rf.ghost1_db": {"value": -3.0, "also": {"ghosts": 1}},
    "signal.rf.ghost1_delay_us": {"also": {"ghosts": 1}},
    "signal.rf.ghost1_phase_deg": {"also": {"ghosts": 1}},
    "signal.rf.impulse_dbuv": {"also": {"impulse_rate_hz": 2000.0}},
    "signal.rf.impulse_us": {"also": {"impulse_rate_hz": 2000.0, "impulse_dbuv": 80.0}},
    "signal.ypbpr.cable_length": {},
    # A Video CD past CIRC at the clip's start loses its first I-picture whole (a grey or black
    # picture); scratches every way leave some of it, which shows the breakup.
    "format.vcd.scratches": {"also": {"direction": "random"}},
    # Its pictures span more sectors than a VCD's: at the disc's start the first I-picture is
    # lost and the whole range is blank.
    "format.svcd.scratches": {"also": {"direction": "random", "position": 50.0}},
    # HDV corrects nearly every burst at the default rate: enough of them that one gets past.
    "format.hdv.burst_length": {"also": {"errors": 20.0}},
}
# Parameters not rendered: those with the same help and pictures as another's (the ghosts after
# the first, the other DV decks' miniDV's, S-Video's composite's, RGB's YPbPr's, Pb's and Pr's Y's, A2A's
# the ADC's).
DUPLICATE = (
    "signal.rf.ghost2",
    "signal.rf.ghost3",
    "signal.rf.ghost4",
    "format.digital8.",
    "format.dvcam.",
    "format.dvcpro.",
    "format.dvcpro50.",
    "format.dvcpro_hd.",
    "signal.svideo.",
    "signal.rgb.",
    "convert.a2a.",
    "signal.ypbpr.pb_",
    "signal.ypbpr.pr_",
)
# Parameters without a still (a key, or a prefix ending in `_`): those that need another input (a
# second station), and those with nothing to see on this PAL picture (hue is an NTSC error, sync
# a matter of lock).
NO_STILL = (
    "signal.rf.interferer_",
    # The sound shows only tuned high, where the carrier's own pattern hides what it carries.
    "signal.rf.sound_",
    "signal.composite.hue",
    "signal.composite.sync_level",
    # The level killer: a weak burst on a good signal is rare; the noise killer is the one to see.
    "convert.adc.killer",
    # Nothing in one frame: wow is a slow sway, crosstalk shows on motion, the head switch is
    # in the last lines, below the picture a TV shows.
    "format.vhs.wow",
    "format.vhs.crosstalk",
    "format.vhs.switch_",
    "format.svhs.wow",
    "format.svhs.crosstalk",
    "format.svhs.switch_",
    "format.video8.wow",
    "format.video8.crosstalk",
    "format.video8.switch_",
    "format.hi8.wow",
    "format.hi8.crosstalk",
    "format.hi8.switch_",
    "format.betamax.wow",
    "format.betamax.crosstalk",
    "format.betamax.switch_",
    "format.ed_beta.wow",
    "format.ed_beta.crosstalk",
    "format.ed_beta.switch_",
    "format.umatic.wow",
    "format.umatic.crosstalk",
    "format.umatic.switch_",
    # A frozen picture looks like any other.
    "format.minidv.clog_both",
    # Over a fraction of a second a scratch's width is all or nothing (the scratches' still
    # shows a breakup); rot's spots are minutes apart.
    "format.dvd.scratch_width",
    "format.dvd.rot",
    "format.dvd.position",
    "format.vcd.scratch_width",
    "format.vcd.rot",
    "format.vcd.position",
    "format.svcd.scratch_width",
    "format.svcd.rot",
    "format.svcd.position",
    # An HDV clog lasts about as long as the clip: it loses the first I-picture, and nothing
    # decodes (black), or it misses the clip.
    "format.hdv.clog",
)
RANGE = "0..0.4"
# The test picture: FFmpeg's testsrc2 (colour bars, a moving gradient line) beside its Mandelbrot
# set (black, smooth gradients, fine detail and curved edges), 576 lines at 25 Hz.
BARS = "testsrc2=size=360x576:rate=25:duration=1"
FRACTAL = (
    "mandelbrot=size=360x576:rate=25:start_x=-0.75:start_y=0.1:start_scale=0.9:"
    "end_scale=0.85:outer=normalized_iteration_count:inner=black"
)


def pipeline(chain):
    nodes = [
        {"id": i, "type": t, "label": label, "params": params}
        for i, (t, label, params) in enumerate(chain)
    ]
    out = len(chain)
    nodes.append(
        {
            "id": out,
            "type": "output.video_file",
            "label": "Output",
            "params": {"rate_control": "lossless"},
        }
    )
    edges = [
        {"from": {"node": i, "port": 0}, "to": {"node": i + 1, "port": 0}}
        for i in range(out)
    ]
    return {"mrvs_pipeline": 2, "seed": 0, "nodes": nodes, "edges": edges}


def value_text(v):
    return ("%g" % v).replace("-", "m")


def render_video(mrvs, work, type_id, param, value, also, nodes, name="out.mkv"):
    """Renders `param` = `value` (a fraction of a second) and returns the video's path."""
    chain, label = chain_for(type_id)
    path = os.path.join(work, "p.json")
    with open(path, "w") as f:
        json.dump(pipeline(chain), f)
    sets = ["--set", f"{label}.{param}={value}"]
    for k, v in also.items():
        sets += ["--set", f"{label}.{k}={v}"]
    for node, params in nodes.items():
        for k, v in params.items():
            sets += ["--set", f"{node}.{k}={v}"]
    video = os.path.join(work, name)
    source = os.path.join(work, "source.mkv")
    cmd = [mrvs, "render", path, "-i", source, "-o", video, "-y", "--range", RANGE] + sets
    subprocess.run(cmd, check=True, capture_output=True)
    return video


def grey_frames(video):
    """The video's frames, small and grey, as bytes."""
    w, h = 180, 144
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", video, "-vf", f"scale={w}:{h}", "-pix_fmt", "gray",
         "-f", "rawvideo", "-"],
        check=True, capture_output=True,
    ).stdout
    return [raw[i:i + w * h] for i in range(0, len(raw) - w * h + 1, w * h)]


def most_damaged(video, reference, skip):
    """The index of the frame of `video` most unlike the same frame of `reference` (skipping
    the first `skip`, while an analog chain's loops settle): where an effect that comes and
    goes shows."""
    a, b = grey_frames(video), grey_frames(reference)
    diffs = [sum(abs(x - y) for x, y in zip(fa, fb)) for fa, fb in zip(a, b)]
    return max(range(skip, len(diffs)), key=lambda i: diffs[i])


def still(mrvs, work, type_id, param, value, default, also, nodes):
    """Renders `param` = `value`, and the same at the default, and returns the path of the
    frame where they differ most, as a JPEG."""
    video = render_video(mrvs, work, type_id, param, value, also, nodes)
    reference = render_video(mrvs, work, type_id, param, default, also, nodes, "ref.mkv")
    # A digital chain has no loops to settle; its first frames are where a lost block has no
    # earlier picture to be concealed with.
    digital = chain_for(type_id)[0][0] is DIGITAL_SOURCE
    index = most_damaged(video, reference, 0 if digital else 3)
    frame = os.path.join(work, f"{type_id}-{param}-{value_text(value)}.jpg")
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-i", video, "-vf", f"select=eq(n\\,{index})",
         "-frames:v", "1", "-q:v", "3", frame],
        check=True,
    )
    return frame


def render(mrvs, work, type_id, param, value, also, nodes, crop=None):
    """Renders `param` = `value` and returns the path of the kept frame (a JPEG)."""
    chain, label = chain_for(type_id)
    path = os.path.join(work, "p.json")
    with open(path, "w") as f:
        json.dump(pipeline(chain), f)
    sets = ["--set", f"{label}.{param}={value}"]
    for k, v in also.items():
        sets += ["--set", f"{label}.{k}={v}"]
    for node, params in nodes.items():
        for k, v in params.items():
            sets += ["--set", f"{node}.{k}={v}"]
    video = os.path.join(work, "out.mkv")
    source = os.path.join(work, "source.mkv")
    cmd = [mrvs, "render", path, "-i", source, "-o", video, "-y", "--range", RANGE] + sets
    subprocess.run(cmd, check=True, capture_output=True)
    frame = os.path.join(work, f"{type_id}-{param}-{value_text(value)}.jpg")
    scale = ["-vf", f"crop={crop}"] if crop else []
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-sseof", "-0.05", "-i", video]
        + scale
        + ["-frames:v", "1", "-q:v", "3", frame],
        check=True,
    )
    return frame


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--mrvs", default=os.path.join(ROOT, "target", "release", "mrvs"))
    ap.add_argument("--sheets", help="write contact sheets of every guide value here")
    ap.add_argument("--only", action="append", default=[], help="type, or type.param")
    args = ap.parse_args()

    listing = json.loads(
        subprocess.run([args.mrvs, "modules", "--json"], check=True, capture_output=True).stdout
    )
    jobs = []
    for m in listing["modules"]:
        type_id = m["type_id"]
        if chain_for(type_id)[0] is None:
            continue
        for p in m["params"]:
            key = f"{type_id}.{p['id']}"
            if not p.get("guide") or p["kind"] not in ("float", "int"):
                continue
            if args.only and not any(key == o or type_id == o for o in args.only):
                continue
            no_still = any(key == n or (n.endswith("_") and key.startswith(n)) for n in NO_STILL)
            if key.startswith(DUPLICATE) or (not args.sheets and no_still):
                continue
            jobs.append((type_id, p, key))

    manifest_path = os.path.join(STILLS, "stills.json")
    manifest = {}
    if not args.sheets and os.path.exists(manifest_path):
        with open(manifest_path) as f:
            manifest = json.load(f)
    with tempfile.TemporaryDirectory() as work:
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", BARS, "-f", "lavfi", "-i", FRACTAL,
             "-filter_complex", "[0][1]hstack,format=yuv444p", "-t", "1", "-c:v", "ffv1",
             os.path.join(work, "source.mkv")],
            check=True,
        )
        for type_id, p, key in jobs:
            extra = STILL.get(key, {})
            also = extra.get("also", {})
            nodes = extra.get("nodes", {})
            values = [v for v, _ in p["guide"]]
            if p["kind"] == "int":
                values = [int(v) for v in values]
            try:
                if args.sheets:
                    os.makedirs(args.sheets, exist_ok=True)
                    # A full-resolution crop of each: the middle of the picture.
                    tiles = [render(args.mrvs, work, type_id, p["id"], v, also, nodes, "360:288:180:144")
                             for v in values]
                    sheet = os.path.join(args.sheets, f"{key.replace('.', '-')}.jpg")
                    inputs = sum((["-i", t] for t in tiles), [])
                    columns = min(3, len(tiles))
                    layout = "|".join(
                        f"{(i % columns) * 360}_{(i // columns) * 288}" for i in range(len(tiles))
                    )
                    subprocess.run(
                        ["ffmpeg", "-v", "error", "-y"] + inputs
                        + ["-filter_complex", f"xstack=inputs={len(tiles)}:layout={layout}:fill=black"
                           if len(tiles) > 1 else "null", "-q:v", "3", sheet],
                        check=True,
                    )
                    print(f"{sheet}: {values}", flush=True)
                else:
                    os.makedirs(STILLS, exist_ok=True)
                    default = p["default"]
                    value = extra.get(
                        "value", max(values, key=lambda v: abs(v - default))
                    )
                    frame = still(
                        args.mrvs, work, type_id, p["id"], value, default, also, nodes
                    )
                    name = f"{key.replace('.', '-')}.jpg"
                    shutil.move(frame, os.path.join(STILLS, name))
                    manifest[key] = {"file": name, "value": value, "also": also}
                    if "note" in extra:
                        manifest[key]["note"] = extra["note"]
                    with open(manifest_path, "w") as f:
                        json.dump(manifest, f, indent=2, sort_keys=True)
                        f.write("\n")
                    print(f"{name}: {p['id']} = {value}", flush=True)
            except subprocess.CalledProcessError as e:
                print(f"{key}: failed: {e.stderr.decode() if e.stderr else e}", file=sys.stderr)


if __name__ == "__main__":
    main()
