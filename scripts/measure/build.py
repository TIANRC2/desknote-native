"""Build a clean, local, ad-hoc signed DeskNote archive. Never launch the app."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[2]
BASE = "2f0f6d4c4451165996bfadacb9e0f536a9503641"
APP = Path("Desknote Native.app")
BIN = APP / "Contents/MacOS/DesknoteNative"
ROLES = ("old", "new")


def check(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def host():
    check(sys.platform == "darwin", "需要在隔离的 macOS 26+ 测试账户下执行")
    version = output("sw_vers", "-productVersion")
    check(int(version.split(".")[0]) >= 26, "需要 macOS 26+")
    return dict(os=version, build=output("sw_vers", "-buildVersion"),
                model=output("sysctl", "-n", "hw.model"), arch=output("uname", "-m"))


def revision(role):
    def git(*args):
        return output("git", *args, cwd=REPO)

    check(git("rev-parse", "v0.6.13^{commit}") == BASE, "v0.6.13 指向异常")
    if role == "old":
        return BASE
    check(not git("status", "--porcelain"), "请先保存待测新版本的全部改动并提交到本地分支")
    return git("rev-parse", "HEAD")


def verify(folder, version, arch, icon_hash):
    app = folder / APP
    expected = dict(CFBundleIdentifier="com.desknote.app", CFBundleExecutable=BIN.name,
                    CFBundleIconFile="icon.icns", LSMinimumSystemVersion="26.0",
                    CFBundleShortVersionString=version, CFBundleVersion=version)
    plist = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    for key, value in expected.items():
        check(plist.get(key) == value, f"Info.plist {key} 应为 {value}")
    check(sha256(app / "Contents/Resources/icon.icns") == icon_hash, "应用图标不匹配")
    check(output("lipo", "-archs", folder / BIN) == arch, "应用架构不匹配")
    output("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)
    signature = output("codesign", "-d", "--verbose=4", app, stderr=subprocess.STDOUT)
    check("Signature=adhoc" in signature, "未使用临时签名")
    return {str(p.relative_to(app)): sha256(p) for p in sorted(app.rglob("*")) if p.is_file()}


def build(role, root):
    system, commit = host(), revision(role)
    check(root != REPO and REPO not in root.parents, "请使用仓库外部的专用输出目录")
    dest = root / role
    dest.mkdir(mode=0o700, parents=True, exist_ok=False)
    source = dest / "source.tar"
    output("git", "archive", "--format=tar", "-o", source, commit, cwd=REPO)
    sdk = output("xcrun", "--sdk", "macosx", "--show-sdk-version")
    check(int(sdk.split(".")[0]) >= 26, "需要 macOS 26+ SDK")
    info = dict(role=role, commit=commit, host=system, sdk=sdk, signing="ad-hoc",
                source_sha256=sha256(source), rustc=output("rustc", "-vV"),
                cargo=output("cargo", "--version"), profile="release")
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        work = Path(tmp)
        output("tar", "-xf", source, "-C", work)
        env = os.environ.copy()
        for name in ("MACOS_CERT_P12_BASE64", "MACOS_CERT_PASSWORD", "BASH_ENV",
                     "CARGO_BUILD_TARGET", "CARGO_BUILD_BUILD_DIR"):
            env.pop(name, None)
        # v0.6.13's bundle_mac.sh always reads target/release under its own checkout.
        env["CARGO_TARGET_DIR"] = str(work / "target")
        for name in ("TMPDIR", "HOME"):
            (work / name).mkdir()
            env[name] = str(work / name)
        env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
        env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))

        def run(log, *args):
            print(" ".join(args), flush=True)
            with (dest / log).open("x") as f:
                subprocess.run(args, check=True, cwd=work, env=env, stdout=f,
                               stderr=subprocess.STDOUT if log.endswith(".log") else None)

        run("metadata.json", "cargo", "metadata", "--format-version", "1", "--no-deps", "--locked")
        packages = json.loads((dest / "metadata.json").read_text())["packages"]
        version = next(p["version"] for p in packages if p["name"] == "desknote-native")
        check(role != "old" or version == "0.6.13", "原版版本号不匹配")
        run("tree.txt", "cargo", "tree", "--locked", "-p", "desknote-native",
            "--prefix", "none", "-e", "normal,build")
        if role == "new":
            tree = (dest / "tree.txt").read_text()
            check(re.search(r"^desknote-macos ", tree, re.M)
                  and not re.search(r"^(egui|egui_richedit|eframe|wgpu|winit) ", tree, re.M),
                  "正式入口尚未切换到独立 AppKit 客户端")
            run("members.log", "cargo", "test", "--locked", "-p", "desknote-core",
                "-p", "desknote-macos", "-p", "desknote-native")
        run("test.log", "cargo", "test", "--locked")
        run("release.log", "cargo", "build", "--release", "--locked", "-p", "desknote-native")
        lock = sha256(work / "Cargo.lock")
        env["CARGO_NET_OFFLINE"] = "true"
        run("bundle.log", "bash", "scripts/bundle_mac.sh")
        check(sha256(work / "Cargo.lock") == lock, "打包时锁文件发生变化")
        bundle = work / "target/release/bundle"
        archive = dest / f"Desknote_Native_{version}_macOS.zip"
        (bundle / archive.name).rename(archive)
        (bundle / APP).rename(dest / APP)
        unpack = dest / "unpacked"
        output("ditto", "-x", "-k", archive, unpack)
        icon = sha256(work / "assets/icons/icon.icns")
        files = verify(dest, version, system["arch"], icon)
        check(files == verify(unpack, version, system["arch"], icon), "ZIP 解压副本不一致")
        info.update(version=version, lock_sha256=lock, zip_sha256=sha256(archive), files=files)
    (dest / "build.json").write_text(json.dumps(info, indent=2) + "\n")
    print(f"已核验 {dest / APP} 和 {archive}，尚未启动或公证")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=ROLES)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        build(args.role, args.root.resolve())
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
