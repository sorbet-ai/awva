# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
"""Prove the app/plugin gate selects each workspace crate and its local dependencies."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
crates = set()
for workspace in (root, root / "rust"):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", "--locked", "--offline"],
        cwd=workspace))
    for package in metadata["packages"]:
        crates.add(Path(package["manifest_path"]).parent.relative_to(root))
        crates.update(Path(dep["path"]).relative_to(root) for dep in package["dependencies"] if dep.get("path"))

with tempfile.TemporaryDirectory() as temp:
    fixture = Path(temp)
    (fixture / "ci").mkdir()
    for name in ("changes.sh", "lib.sh", "common.sh"):
        shutil.copyfile(root / "ci" / name, fixture / "ci" / name)
    env = os.environ.copy()
    env.pop("GITHUB_OUTPUT", None)

    def run(*args):
        return subprocess.check_output(args, cwd=temp, env=env, text=True).strip()

    run("git", "init", "-q")
    run("git", "config", "user.name", "ci")
    run("git", "config", "user.email", "ci@localhost")
    run("git", "config", "core.autocrlf", "false")
    run("git", "add", ".")
    run("git", "commit", "-qm", "fixture")
    for path in [p / "src" / "lib.rs" for p in sorted(crates)] + [Path("README.md")]:
        file = fixture / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text('compile_error!("CI dependency sentinel");\n')
        run("git", "add", path)
        run("git", "commit", "-qm", str(path))
        result = run(os.environ.get("GIT_BASH", "bash"), "ci/changes.sh", "HEAD~1")
        expected = "plugins=false" if path.suffix == ".md" else "plugins=true"
        if result != expected:
            raise SystemExit(f"{path}: got {result!r}, expected {expected!r}")
        print(path, result)
