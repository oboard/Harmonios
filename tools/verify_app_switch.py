#!/usr/bin/env python3
r"""Compare ordered app-switch captures against a known-good run (requires Pillow >= 9.1).

Use matching, zero-padded JPEG/PNG filenames in both directories. Example:
  python3 tools/verify_app_switch.py expected/ actual/ --max-mae 10
  python3 tools/verify_app_switch.py expected/ actual/ --hilog run.log --pid 1234 \
      --max-boot-ms 45000 --max-rss-mb 4200

Use one device, locale, theme and layout per pair. Only the top 5% (clock) is
ignored. Calibrate the RGB mean absolute error limit on repeated runs. Log
metrics cover the supplied PID and log window, not individual gestures.
Use --require-guest 42 with a complete log from launch through the last
capture to reject stale frames left after a guest fault or exit.
Exit 0 on pass, 1 for a regression, 2 for invalid or missing evidence.
"""

import argparse
import json
import math
from pathlib import Path
import re
import statistics
import sys

from PIL import Image, ImageChops, ImageStat


def captures(folder):
    return {p.name: p for p in folder.iterdir()
            if p.is_file() and p.suffix.lower() in {".jpg", ".jpeg", ".png"}}


def sample(path):
    with Image.open(path) as image:
        width, height = image.size
        region = image.crop((0, height // 20, width, height)).convert("RGB")
        return image.size, region.resize((128, 128), Image.Resampling.BOX)


def distance(a, b):
    return sum(ImageStat.Stat(ImageChops.difference(a, b)).mean) / 3


def verify(expected, actual, limit):
    refs, frames = captures(expected), captures(actual)
    if expected.samefile(actual) or len(refs) < 2 or refs.keys() != frames.keys():
        raise ValueError("use separate directories with the same two or more capture names")
    if not math.isfinite(limit) or not 0 <= limit < 255:
        raise ValueError("invalid --max-mae")
    results = []
    previous = None
    has_transition = False
    for name in sorted(refs):
        if refs[name].samefile(frames[name]):
            raise ValueError(f"{name}: reference and capture are the same file")
        size, ref = sample(refs[name])
        observed, frame = sample(frames[name])
        if max(ImageStat.Stat(ref).stddev) < 1:
            raise ValueError(f"{name}: blank reference")
        error = distance(ref, frame)
        failures = []
        if observed != size:
            failures.append("geometry")
        if max(ImageStat.Stat(frame).stddev) < 1:
            failures.append("blank")
        if error > limit:
            failures.append("mismatch")
        if previous is not None:
            if previous[0] != size:
                has_transition = True
            elif distance(previous[1], ref) > 1:
                has_transition = True
                # A small UI change can be lost in a full-screen average.
                if distance(previous[1], frame) < error:
                    failures.append("closer_to_previous_page")
        results.append({"file": name, "mae": round(error, 3), "failures": failures})
        previous = size, ref
    if not has_transition:
        raise ValueError("reference sequence contains no visible transition")
    return results


def metrics(lines, pid, require_guest=None):
    prefix = re.compile(r"^\s*\d+-\d+\s+[0-9:.]+\s+(\d+)\s+\d+\s+\w\s+\S*/Harmonios\w*:\s+")
    boot, rss, fps = [], [], []
    ready = False
    failure = None
    event = re.compile(r"VPM (ready|fault|exited) pid=([0-9]+) exe=([^ ]+)")
    for line in lines:
        match = prefix.match(line)
        if not match or int(match[1]) != pid:
            continue
        text = line[match.end():]
        if require_guest is not None and match[0].rstrip().endswith("/HarmoniosSim:"):
            guest = event.match(text.rstrip())
            if guest and int(guest[2]) == require_guest and guest[3] != "/usr/libexec/xpcproxy":
                if guest[1] == "ready":
                    ready = True
                elif failure is None:
                    failure = guest[1]
        if m := re.match(r"BOOT_READY\b.*?elapsedMs=(\d+)", text):
            boot.append(int(m[1]))
        elif m := re.match(r"SimMemStats#\d+\b.*?VmRSS=(\d+)MB", text):
            rss.append(int(m[1]))
        elif m := re.match(r"SimFps1s\b.*?\bfps=(\d+(?:\.\d+)?)\b", text):
            fps.append(float(m[1]))
    if len(boot) > 1:
        raise ValueError("multiple boots for this PID, trim the log to one run")
    if not (boot or rss or fps):
        raise ValueError("no matching Harmonios samples for this PID")
    stats = {"boot_ms": boot[0] if boot else None, "max_rss_mb": max(rss, default=None),
             "rss_samples": len(rss), "fps_samples": len(fps),
             "median_window_fps": statistics.median(fps) if fps else None}
    if require_guest is not None:
        if not ready and failure is None:
            raise ValueError("missing VPM evidence for required guest PID")
        stats["guest_pid"] = require_guest
        stats["guest_failure"] = failure
    return stats


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("expected", type=Path)
    parser.add_argument("actual", type=Path)
    parser.add_argument("--max-mae", type=float, default=10.0)
    parser.add_argument("--hilog", type=Path)
    parser.add_argument("--pid", type=int)
    parser.add_argument("--require-guest", type=int, metavar="GUEST_PID",
                        help="require a VPM ready event and reject faults or exits of this guest")
    parser.add_argument("--max-boot-ms", type=int)
    parser.add_argument("--max-rss-mb", type=int)
    parser.add_argument("--min-median-fps", type=float)
    args = parser.parse_args(argv)
    try:
        results = verify(args.expected, args.actual, args.max_mae)
        stats = {}
        if args.require_guest is not None and (args.require_guest < 1 or args.hilog is None):
            raise ValueError("--require-guest requires a positive guest PID and --hilog")
        if args.hilog is not None:
            if not args.pid or args.pid < 1:
                raise ValueError("--hilog requires a positive --pid")
            with args.hilog.open(encoding="utf-8", errors="replace") as log:
                stats = metrics(log, args.pid, args.require_guest)
        elif args.pid is not None:
            raise ValueError("--pid requires --hilog")
        failures = []
        for field, limit, minimum in [("boot_ms", args.max_boot_ms, False),
                                      ("max_rss_mb", args.max_rss_mb, False),
                                      ("median_window_fps", args.min_median_fps, True)]:
            if limit is None:
                continue
            if not math.isfinite(limit) or limit < 0 or stats.get(field) is None:
                raise ValueError(f"invalid limit or missing log samples for {field}")
            if (stats[field] < limit if minimum else stats[field] > limit):
                failures.append(field)
        passed = not (failures or stats.get("guest_failure") or any(item["failures"] for item in results))
        print(json.dumps({"passed": passed, "frames": results, "metrics": stats,
                          "threshold_failures": failures}, ensure_ascii=False, indent=2))
        return 0 if passed else 1
    except (OSError, ValueError, Image.DecompressionBombError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())