#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
"""The licence texts of the Rust crates the plugins' binaries are built from: awva-plugin's
dependencies on this platform (cargo metadata; not its build tools, macros or tests), each crate's
licence files into DIR/rust/<crate>-<version>/, and DIR/rust/CRATES.md, the list with each crate's
licence. awva's own crates are under awva's LICENSE. A crate that ships no licence file (the objc2
crates keep theirs in their repository only) gets the text of its licence: Apache-2.0's (awva's
LICENSE) when its licence allows it, else MIT's with its authors (its project's when it names
none); CRATES.md says so. Fails for a crate with neither.

Usage: tools/rust_licenses.py DIR [TARGET]     (TARGET: a Rust target triple, default this PC's)
"""
import json
import os
import shutil
import subprocess
import sys

MIT = """MIT License

Copyright (c) {authors}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES
OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
"""


def main() -> int:
    out = os.path.join(sys.argv[1], "rust")
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    target = sys.argv[2] if len(sys.argv) > 2 else None
    if not target:
        vv = subprocess.run(["rustc", "-vV"], cwd=here, capture_output=True, text=True, check=True).stdout
        target = next(l.split(":", 1)[1].strip() for l in vv.splitlines() if l.startswith("host:"))
    meta = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            cwd=here, capture_output=True, text=True, check=True,
        ).stdout
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = next(p["id"] for p in meta["packages"] if p["name"] == "awva-plugin")
    # what is linked: the normal dependencies, transitively (a macro crate runs in the compiler only)
    seen, stack = set(), [root]
    while stack:
        i = stack.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                p = packages[d["pkg"]]
                if not any("proc-macro" in t["kind"] for t in p["targets"]):
                    stack.append(d["pkg"])
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    rows, missing = [], []
    for i in sorted(seen, key=lambda i: (packages[i]["name"], packages[i]["version"])):
        p = packages[i]
        if p["name"].startswith("awva-"):
            continue
        src = os.path.dirname(p["manifest_path"])
        files = [f for f in sorted(os.listdir(src)) if f.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"))]
        files = [f for f in files if os.path.isfile(os.path.join(src, f))]
        d = os.path.join(out, f"{p['name']}-{p['version']}")
        lic = p.get("license") or ""
        note = ""
        if files:
            os.makedirs(d)
            for f in files:
                shutil.copy(os.path.join(src, f), d)
        elif "Apache-2.0" in lic.replace("/", " OR ").split(" OR ") or "Apache-2.0" in lic.split():
            os.makedirs(d)
            shutil.copy(os.path.join(os.path.dirname(here), "LICENSE"), os.path.join(d, "LICENSE-APACHE"))
            note = " (the crate ships no licence file: Apache-2.0's text)"
        elif lic.strip() == "MIT":
            # (its authors; none named: its project's, by its repository)
            who = ", ".join(a.split(" <")[0] for a in p.get("authors") or []) or f"the {p['name']} authors ({p.get('repository') or 'crates.io'})"
            os.makedirs(d)
            with open(os.path.join(d, "LICENSE-MIT"), "w", encoding="utf-8", newline="\n") as f:
                f.write(MIT.format(authors=who))
            note = " (the crate ships no licence file: MIT's text, with its authors)"
        else:
            missing.append(f"{p['name']} {p['version']}")
            continue
        rows.append(f"| {p['name']} | {p['version']} | {lic or '(see its files)'}{note} | {p.get('repository') or ''} |")
    with open(os.path.join(out, "CRATES.md"), "w", encoding="utf-8", newline="\n") as f:
        f.write(f"# The Rust crates in the plugins ({target})\n\nEach crate's licence files are in its folder here.\n\n")
        f.write("| crate | version | licence | repository |\n|---|---|---|---|\n")
        f.write("\n".join(rows) + "\n")
    if missing:
        print("rust_licenses.py: no licence file in " + ", ".join(missing), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
