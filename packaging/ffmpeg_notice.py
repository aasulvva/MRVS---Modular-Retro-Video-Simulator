#!/usr/bin/env python3
"""Writes FFMPEG.md for a release archive: which FFmpeg build is bundled, where its exact source and
build scripts are, and how it was configured.

Usage:
  python3 -I packaging/ffmpeg_notice.py --ffmpeg-dir DIR --release TAG --build NAME OUT.md
  python3 -I packaging/ffmpeg_notice.py --none OUT.md

DIR is an extracted BtbN/FFmpeg-Builds "gpl-shared" build (with bin/ffmpeg); TAG and NAME are its
release tag and build name (FFMPEG_RELEASE and FFMPEG_BUILD, set by
.github/actions/install-ffmpeg). --none writes the notice for an archive that bundles no FFmpeg.
"""

import argparse
import re
import subprocess
from pathlib import Path

BTBN = "https://github.com/BtbN/FFmpeg-Builds"
FFMPEG_GIT = "https://github.com/FFmpeg/FFmpeg"

NONE = """\
# FFmpeg

This archive does not include FFmpeg. MRVS uses the FFmpeg 8.x shared libraries installed on your
system (libavcodec.so.62 and the others of that release). For every codec option it needs a GPL
build with libx264 and libx265: run `mrvs info` to see which encoders are missing; the GUI greys out
codecs your FFmpeg lacks. Fedora's `ffmpeg-free` has no x264/x265; RPM Fusion's `ffmpeg` has both.

The AppImage and the Windows zip bundle a GPL FFmpeg build instead.
"""


def bundled(ffmpeg_dir: Path, release: str, build: str) -> str:
    exe = next(p for p in (ffmpeg_dir / "bin" / "ffmpeg", ffmpeg_dir / "bin" / "ffmpeg.exe") if p.exists())
    version = subprocess.run(
        [exe, "-hide_banner", "-version"], check=True, capture_output=True, text=True
    ).stdout.splitlines()[0]
    buildconf = subprocess.run(
        [exe, "-hide_banner", "-buildconf"], check=True, capture_output=True, text=True
    ).stdout.strip("\n")
    m = re.search(r"-g([0-9a-f]{7,40})$", build)
    if not m:
        raise SystemExit(f"can't find the FFmpeg commit in the build name {build!r}")
    commit = m.group(1)
    libs = sorted(set(re.findall(r"--enable-(lib[a-z0-9_-]+)", buildconf)))
    return f"""\
# FFmpeg

MRVS bundles the FFmpeg shared libraries (libavcodec, libavformat, libavutil, libswscale,
libswresample, libavfilter, libavdevice) from a prebuilt GPL build by BtbN/FFmpeg-Builds. That build
is configured with `--enable-gpl --enable-version3`, so FFmpeg as distributed here is licensed under
the GNU General Public License, version 3 (`FFMPEG-LICENSE.txt`), the same licence as MRVS.

- Version: `{version}`
- FFmpeg source, the exact commit: {FFMPEG_GIT}/commit/{commit}
  (`git clone {FFMPEG_GIT}.git && git checkout {commit}`; also https://git.ffmpeg.org/ffmpeg.git)
- Build: `{build}` from the release {BTBN}/releases/tag/{release}
- Build scripts at the commit that produced it, which pin the source of every library below:
  {BTBN}/tree/{release}

The FFmpeg libraries have further libraries built into them: every one the configuration below
enables. Among them are x264 (GPL-2.0-or-later, https://code.videolan.org/videolan/x264) and x265
(GPL-2.0-or-later, https://bitbucket.org/multicoreware/x265_git), which MRVS's H.264 and H.265 output
uses, and:

{", ".join(f"`{lib}`" for lib in libs)}

Each keeps its own licence; the build scripts above give the source of each, and its licence text
is part of that source.

## Configuration

```
{buildconf}
```
"""


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--ffmpeg-dir", type=Path)
    parser.add_argument("--release")
    parser.add_argument("--build")
    parser.add_argument("--none", action="store_true", help="the archive bundles no FFmpeg")
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.none:
        text = NONE
    elif args.ffmpeg_dir and args.release and args.build:
        text = bundled(args.ffmpeg_dir, args.release, args.build)
    else:
        parser.error("give --none, or --ffmpeg-dir, --release and --build")
    args.out.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
