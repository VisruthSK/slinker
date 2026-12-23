import json
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ARK = "https://github.com/posit-dev/ark"
HERE = Path(__file__).resolve().parent
CRATE = HERE / "oak_semantic"
ROOT = HERE.parent.parent


def git(directory, *arguments):
    return subprocess.run(
        ["git", "-c", "core.autocrlf=false", *arguments],
        cwd=directory,
        capture_output=True,
        text=True,
    )


def checked(result):
    if result.returncode != 0:
        sys.exit(result.stderr)


def inline(value):
    if isinstance(value, dict):
        fields = ", ".join(f"{key} = {inline(item)}" for key, item in value.items())
        return f"{{ {fields} }}"
    if isinstance(value, list):
        return f"[{', '.join(inline(item) for item in value)}]"
    return json.dumps(value)


def dependency(name, spec, shared, revision):
    resolved = shared[name]
    if isinstance(resolved, str):
        resolved = {"version": resolved}
    if "path" in resolved:
        resolved = {"git": ARK, "rev": revision}
    local = {key: value for key, value in spec.items() if key != "workspace"}
    return {**resolved, **local}


def manifest(checkout, revision):
    crate = tomllib.loads((checkout / "crates/oak_semantic/Cargo.toml").read_text("utf-8"))
    workspace = tomllib.loads((checkout / "Cargo.toml").read_text("utf-8"))["workspace"]
    lines = ["[package]"]
    for key, value in crate["package"].items():
        if isinstance(value, dict):
            value = workspace["package"][key]
        lines.append(f"{key} = {inline(value)}")
    lines += ["", "[features]"]
    lines += [f"{key} = {inline(value)}" for key, value in crate["features"].items()]
    lines += ["", "[dependencies]"]
    for name, spec in sorted(crate["dependencies"].items()):
        resolved = dependency(name, spec, workspace["dependencies"], revision)
        lines.append(f"{name} = {inline(resolved)}")
    lines += ["", "[workspace]"]
    return "\n".join(lines) + "\n"


def main():
    pins = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["dependencies"]
    revision = pins["oak_core"]["rev"]
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as directory:
        checkout = Path(directory)
        checked(git(checkout, "init", "-q"))
        checked(git(checkout, "fetch", "-q", "--depth", "1", ARK, revision))
        checked(git(checkout, "checkout", "-q", "FETCH_HEAD"))
        for patch in sorted((HERE / "patches").glob("*.patch")):
            result = git(checkout, "apply", str(patch))
            if result.returncode != 0:
                sys.exit(f"{patch.name} does not apply to Ark {revision}:\n{result.stderr}")
        shutil.rmtree(CRATE, ignore_errors=True)
        shutil.copytree(checkout / "crates/oak_semantic/src", CRATE / "src")
        shutil.copy(checkout / "LICENSE", CRATE / "LICENSE")
        (CRATE / "Cargo.toml").write_text(manifest(checkout, revision), "utf-8", newline="\n")


main()
