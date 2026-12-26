"""Run the pre-switch checks without signing, installing, publishing or opening the regular client."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
APPLE = ("aarch64-apple-darwin", "x86_64-apple-darwin")
WINDOWS = "x86_64-pc-windows-msvc"
LEGACY = {"egui", "egui_richedit", "eframe", "winit", "wgpu"}


def check(options, scratch):
    env = os.environ.copy()
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    replay = scratch / "replay"
    env.update(DESKNOTE_REPLAY=str(replay), PYTHONUTF8="1", PYTHONDONTWRITEBYTECODE="1")
    # The old UI tests implicitly read their platform profile.
    for key in ("HOME", "LOCALAPPDATA", "TMPDIR", "TEMP", "TMP"):
        directory = scratch / key
        directory.mkdir()
        env[key] = str(directory)

    def run(*command, capture=False):
        print("+", *command, flush=True)
        return subprocess.run(command, check=True, cwd=ROOT, env=env, text=True,
                              stdout=subprocess.PIPE if capture else None).stdout

    run(sys.executable, "scripts/baseline/replay.py", "create", replay)
    for group in ("baseline", "measure"):
        run(sys.executable, "-m", "unittest", "discover", "-s", "scripts/" + group, "-v")
    run("cargo", "test", "--locked", "--workspace")
    run(sys.executable, "scripts/compat/check.py", replay)
    for package in ("desknote-core", "desknote-macos"):
        for target in APPLE:
            tree = run("cargo", "tree", "--locked", "-p", package, "--prefix", "none",
                       "--target", target, "-e", "normal,build", capture=True)
            bad = LEGACY.intersection(line.split()[0] for line in tree.splitlines() if line)
            if bad:
                raise SystemExit(f"{package} / {target}: unexpected dependencies {sorted(bad)}")
    if options.cross:
        for target in (*APPLE, WINDOWS):
            run("cargo", "check", "--locked", "--all-targets", "-p", "desknote-native",
                "--target", target)
        for target in APPLE:
            run("cargo", "check", "--locked", "--all-targets", "-p", "desknote-macos",
                "--target", target)
    if options.smoke:
        run("cargo", "run", "--locked", "-p", "desknote-macos", "--bin",
            "desknote-editor-lab", "--", "--smoke", replay)
    run(sys.executable, "scripts/baseline/replay.py", "verify", replay)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cross", action="store_true", help="Check all three installed Rust targets")
    parser.add_argument("--smoke", action="store_true", help="Exercise NSTextView in a macOS session")
    args = parser.parse_args()
    if args.smoke and sys.platform != "darwin":
        parser.error("--smoke requires macOS")
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target) as tmp:
        check(args, Path(tmp))
