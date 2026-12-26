"""Exercise the actual v0.6.13 model without starting a desktop application."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
OLD = "2f0f6d4c4451165996bfadacb9e0f536a9503641"


def source(name):
    return subprocess.check_output(["git", "show", f"{OLD}:{name}"], cwd=ROOT).decode()


def between(text, start, end):
    a = text.index(start)
    return text[a:text.index(end, a)]


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("samples", nargs="*", type=Path, help="Synthetic HTML files or fixture roots")
    parser.add_argument("--baseline-only", action="store_true")
    args = parser.parse_args()
    # Isolate obsolete dependencies and their tests from every application target.
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        tmp = Path(tmp)
        manifest = """[package]
name = "desknote-compat"
version = "0.0.0"
edition = "2024"
[workspace]
[dependencies]
egui_richedit = "0.18"
"""
        if not args.baseline_only:
            manifest += 'desknote-core = { path = ' + json.dumps(str(ROOT / 'crates/desknote-core')) + ' }\n'
        (tmp / "Cargo.toml").write_text(manifest)
        (tmp / "Cargo.lock").write_text(source("Cargo.lock"))
        src = tmp / "src"
        src.mkdir()
        (src / "document.rs").write_text(source("src/document.rs"))
        clip = source("src/clipboard.rs")
        (src / "clipboard.rs").write_text(between(clip, "#[derive(Clone, Debug, PartialEq)]\npub struct ClipFile", "pub struct SystemClipboard"))
        history = source("src/history.rs")
        (src / "history.rs").write_text("use crate::clipboard::{ClipFile, ClipboardSegment};\n" +
            between(history, "#[derive(Clone, Debug)]", "/// 系统剪贴板") + history[history.index("fn build_steps("):])
        main = "#![allow(dead_code)]\nmod document; mod clipboard; mod history;\n"
        if args.baseline_only:
            main += "fn main() {}"
        else:
            (src / "adapter.rs").write_bytes((ROOT / "src/document.rs").read_bytes())
            main += "#[allow(unused_imports)] mod adapter;\n"
            main += (Path(__file__).parent / "compare.rs").read_text()
        (src / "main.rs").write_text(main)
        def cargo(*cmd):
            subprocess.run(["cargo", *cmd], cwd=tmp, check=True)
        cargo("test", "--target-dir", str(ROOT / "target/compat"))
        if not args.baseline_only:
            # Executing the binary directly also avoids printing all sample names.
            cargo("build", "--locked", "--target-dir", str(ROOT / "target/compat"))
            exe = ROOT / "target/compat/debug/desknote-compat"
            if not exe.is_file():
                exe = exe.with_suffix(".exe")
            subprocess.run([exe, *(p.resolve(strict=True) for p in args.samples)], check=True)


if __name__ == "__main__":
    (ROOT / "target").mkdir(exist_ok=True)
    run()
