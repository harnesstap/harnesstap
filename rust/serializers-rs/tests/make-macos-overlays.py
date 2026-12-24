#!/usr/bin/env python3
"""Writes `fixtures/macos/<name>.json`: what the original answers on macOS where it is not what
it answers on Linux, as `[path, value]` pairs over the Linux recording. Differing answers come from
`/tmp` being a link and from a disk that ignores case.

Run on macOS, after the recorders below were run there, in a clone whose HEAD holds the Linux
recordings and whose working tree holds the new ones:

    python3 rust/serializers-rs/tests/make-macos-overlays.py <clone>
"""
import json
import pathlib
import re
import subprocess
import sys

clone = pathlib.Path(sys.argv[1])
rust = pathlib.Path(__file__).resolve().parents[2]
# Which lists to compare, and whether to replace an entry (or each of its calls) whole: its random
# ids go together.
FILES = {
    "fs-layer-rs": {"fs-layer": (None, False), "safe-removal": (["scenarios"], "calls")},
    "lockfile-rs": {"lockfile": (["diffs"], True)},
    "serializers-rs": {
        "base-serializer": (None, False),
        "codex": (None, False),
        "cursor": (None, False),
        "grok-build": (None, False),
        "scanner": (None, False),
        "materialize": (["scenarios"], True),
        "materialize-write": (None, False),
    },
}


def masked(value):
    text = json.dumps(value, sort_keys=True)
    text = re.sub(r"01[0-9A-HJKMNP-TV-Z]{24}", "<id>", text)
    return re.sub(r"\d{4}-\d\d-\d\dT[\d:.]+Z", "<time>", text)


def walk(linux, macos, path, out):
    if isinstance(linux, dict) and isinstance(macos, dict) and linux.keys() == macos.keys():
        for key in linux:
            walk(linux[key], macos[key], [*path, key], out)
    elif isinstance(linux, list) and isinstance(macos, list) and len(linux) == len(macos):
        for i, pair in enumerate(zip(linux, macos)):
            walk(*pair, [*path, i], out)
    elif linux != macos or type(linux) is not type(macos):
        out.append([path, macos])


for crate, files in FILES.items():
    for name, (lists, whole) in files.items():
        file = f"rust/{crate}/tests/fixtures/{name}.json"
        show = ["git", "-C", str(clone), "show", f"HEAD:{file}"]
        linux = json.loads(subprocess.run(show, capture_output=True, check=True).stdout)
        macos = json.loads((clone / file).read_text())
        out = []
        for key in lists or linux:
            if not whole:
                walk(linux[key], macos[key], [key], out)
                continue
            assert len(linux[key]) == len(macos[key]), (name, key)
            for i, (a, b) in enumerate(zip(linux[key], macos[key])):
                if whole == "calls":
                    assert len(a["calls"]) == len(b["calls"]), a["name"]
                    # The test skips this one on macOS, which has no second disk to write to.
                    if a["name"] != "another filesystem":
                        out += [
                            [[key, i, "calls", j], y]
                            for j, (x, y) in enumerate(zip(a["calls"], b["calls"]))
                            if masked(x) != masked(y)
                        ]
                elif masked(a) != masked(b):
                    out.append([[key, i], b])
        lines = ",\n".join(json.dumps(o, ensure_ascii=False, separators=(",", ":")) for o in out)
        target = rust / crate / "tests/fixtures/macos" / f"{name}.json"
        target.write_text(f"[\n{lines}\n]\n")
        print(f"{crate} {name}: {len(out)} answers, {target.stat().st_size} bytes")
