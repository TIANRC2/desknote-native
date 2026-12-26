"""Generate and verify isolated, synthetic DeskNote v0.6.13 fixtures. No app or network I/O."""

import argparse
import base64
from collections import Counter
import hashlib
import html
import json
import os
from pathlib import Path
import re
import struct
import time
import zipfile
import zlib


DATA = Path("home/Library/Application Support/com.desknote.app")
VERSION = "desknote-v0.6.13-replay-1"
REF = re.compile(r'(?:data-file="|attachment://)((?:link-)?[0-9a-f]{16}(?:-\d+)?)"')


def write(path, payload):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as stream:
        stream.write(payload.encode("utf-8") if isinstance(payload, str) else payload)


def write_json(path, value, bom=False):
    write(path, ("\ufeff" if bom else "") + json.dumps(
        value, ensure_ascii=False, sort_keys=True, indent=2) + "\n")


def key_for(data):
    # Match attachments::hash_bytes, including u64 wrapping.
    value = 0xCBF29CE484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def png(width, height, number):
    """Alternating RGB and RGBA charts, each with a distinct coloured grid."""
    def chunk(kind, payload):
        return (struct.pack(">I", len(payload)) + kind + payload
                + struct.pack(">I", zlib.crc32(kind + payload)))

    alpha = number % 2 == 1
    header = struct.pack(">IIBBBBB", width, height, 8, 6 if alpha else 2, 0, 0, 0)
    encoder = zlib.compressobj()
    blocks = []
    for row in range(10):
        line = bytearray(b"\0")  # PNG filter None
        for col in range(10):
            pixel = bytes([25 * col, 24 * row, 30 * number])
            if alpha:
                pixel += bytes([255 if (row + col) % 2 else 80])
            line.extend(pixel * (width // 10))
        blocks.append(encoder.compress(line * (height // 10)))
    data = b"".join(blocks) + encoder.flush()
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", data) + chunk(b"IEND", b"")


def pdf():
    """A single vector rectangle, no fonts, scripts or external resources."""
    stream = b"0.1 0.5 0.7 rg 20 20 160 60 re f\n"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        (b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] "
         b"/Resources << >> /Contents 4 0 R >>"),
        b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"endstream",
    ]
    data = b"%PDF-1.4\n"
    xref = b"xref\n0 5\n0000000000 65535 f \n"
    for number, obj in enumerate(objects, 1):
        xref += b"%010d 00000 n \n" % len(data)
        data += b"%d 0 obj\n" % number + obj + b"\nendobj\n"
    return data + xref + b"trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % len(data)


def card(key, name, mime, data):
    label = html.escape(name)
    return (f'<span class="note-file" data-file="{key}" data-name="{label}" '
            f'data-mime="{mime}" data-size="{len(data)}">{label}</span>')


class Profile:
    def __init__(self, root, custom=False):
        self.root = root
        self.cache = root / ("自定义 Cache" if custom else DATA / "files")
        self.settings = {"desknote.saveDir": str(root / "notes")}
        if custom:
            self.settings["desknote.cacheDir"] = str(self.cache)
        self.index = {"notes": {}}

    def cache_bytes(self, data):
        key = key_for(data)
        write(self.cache / key, data)
        return key

    def note(self, name, body):
        path = self.root / "notes" / name
        write(path, body)
        # v0.6.13 sync_note counts attachment:// and data-file, not bare image keys.
        refs = Counter(REF.findall(body))
        if refs:
            self.index["notes"][str(path).replace("/", "\\").lower()] = refs

    def finish(self):
        write_json(self.root / DATA / "settings.json", self.settings, bom=True)
        write_json(self.root / DATA / "attachments.json", self.index)


def overview(profile, image, report):
    # Include rows on both sides of the 200-note cap. The app prefers birth
    # time over mtime. Separate the oldest cohort even on coarse filesystems.
    for index in range(205):
        if index == 5:
            time.sleep(0.05)
        suffix = ("html", "htm", "HTML")[index % 3]
        body = {
            200: "界内词" + "页" * 317 + "界外检索词",
            201: "字节前" + "<!--" + "x" * (256 * 1024) + "-->字节外检索词",
            202: report,
            203: '<img src="attachment://00000000000000fe" alt="缺失缩略图">',
            204: image,
        }.get(index, f"第 {index:03d} 篇")
        profile.note(f"T07/{index:03d}.{suffix}", f"<p>{body}</p>")
    profile.note("T07/目录.html/嵌套.html", "<p>不递归</p>")
    profile.note("T07/忽略.txt", "非便笺")


def failure_cases(root):
    profile = Profile(root, custom=True)
    profile.settings.update({
        "desknote.attachmentMode": "reference",
        "desknote.autoAdd": "off",
        "desknote.autoAddText": "on",
        "desknote.deleteOnPaste": "off",
        "desknote.shortcut.find": "Ctrl+Shift+F",
        "desknote.hotkey.open": "Ctrl+Alt+Shift+B",
        "legacy.unknown": {"preserve": True},
    })
    data = b"synthetic log\n"
    key = profile.cache_bytes(data)
    write(profile.cache / "保留.txt", "非缓存文件")
    write(root / "冲突 Cache" / key, b"different contents")
    write(root / "相同 Cache" / key, data)
    profile.note("中文 A/T08.html", "<p>" + card(key, "A.log", "text/plain", data) * 2 + "</p>")
    original = root / "引用 原件" / "A.log"
    write(original, data)
    link = "link-" + key_for(str(original).encode())
    offline = root / "未挂载 Volume" / "B.log"
    lost = "link-" + key_for(str(offline).encode())
    profile.index["links"] = {link: str(original), lost: str(offline)}
    profile.note("T08-links.html", "<p>" + card(link, "A.log", "text/plain", data)
                 + card(lost, "B.log", "text/plain", data) + "</p>")
    profile.note("T08-missing.html", '<p>缺图<img src="attachment://00000000000000ff">'
                 + card("00000000000000ff-2", "lost.log", "text/plain", data) + "</p>")
    profile.finish()
    write(root / "corrupt/attachments.json", '{"notes":{')
    write(root / "corrupt/settings.json", '{"desknote.theme":')
    if os.name == "posix":
        (root / "readonly").mkdir(mode=0o555)


def update_cases(root):
    # Inputs for parse_manifest and a local fake transport. Never install them.
    targets = ("darwin-aarch64", "darwin-x86_64", "windows-x86_64-nsis")
    cases = [
        ("current", "0.6.13", targets),
        ("wrong-platform", "0.6.14", ["unsupported"]),
        ("unavailable", "0.6.14", targets),
        ("invalid-signature", "0.6.14", targets),
    ]
    for name, version, platforms in cases:
        write_json(root / f"{name}.json", {
            "version": version,
            "platforms": {key: {
                "url": f"https://replay.invalid/{name}/{key}",
                "signature": "invalid!",
            } for key in platforms},
        })
    write(root / "invalid-package.bin", b"not an installer\n")


def fixtures(root):
    profile = Profile(root)
    small = png(300, 200, 1)
    report, log = pdf(), "合成日志\n".encode()
    src = profile.cache_bytes(small)
    image = f'<img src="attachment://{src}" alt="图 &amp; 例">'
    report_card = card(profile.cache_bytes(report), "报告.pdf", "application/pdf", report)
    log_card = card(profile.cache_bytes(log), "A&B.log", "text/plain", log)

    profile.note("T01.html", "<p></p>")
    profile.note("T02.html", f"<p><strong>说明 A</strong>😀e\u0301{image}图后<br>下一行</p>"
                 f"<p></p><p>说明 B{report_card}<em>中间</em>{log_card}末尾</p>")
    inline = base64.b64encode(small).decode("ascii")
    profile.note("T02-legacy.htm", '<p><b>粗</b><i>斜</i><u>线</u><del>删</del>&lt;&amp;&gt;'
                 f'<img src="{src}"><img src="data:image/png;base64,{inline}"></p>')
    profile.note("T03.html", "<p>导入位置</p>")
    write(root / "T03/import.bin", b"x" * (8 * 1024 * 1024 + 1))
    for name, media in (("A", image), ("B", image + report_card), ("C", log_card)):
        profile.note(f"T04-{name}.html", f"<p>窗口 {name}{media}</p>")
    images = [profile.cache_bytes(png(3000, 2000, n)) for n in range(1, 7)]
    profile.note("T05.html", "".join(f'<p><img src="attachment://{key}" alt="{n}"></p>'
                                     for n, key in enumerate(images, 1)))
    profile.note("T06.html", "".join(
        f"<p>第 {i:04d} 段，重复查找。😀e\u0301</p>" for i in range(2048)))
    overview(profile, image, report_card)
    failure_cases(root / "T08")
    profile.note("T09.html", f"<p>说明 A{report_card}{image}说明 B</p>")
    write(root / "T09/纯文.txt", "合成文字 😀e\u0301")
    write(root / "T09/图片.png", small)
    write(root / "T09/报告.pdf", report)
    update_cases(root / "T10")
    profile.finish()


def inventory(root):
    result = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"拒绝符号链接 {path.name}")
        if path.is_file():
            name = path.relative_to(root).as_posix()
            if name not in ("manifest.json", "baseline.zip"):
                result[name] = path
    return result


def fingerprint(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def create(root):
    root.mkdir(mode=0o700, exist_ok=False)
    fixtures(root)
    files = inventory(root)
    manifest = {"version": VERSION, "files": {}}
    with zipfile.ZipFile(root / "baseline.zip", "x", zipfile.ZIP_DEFLATED) as archive:
        for name, path in files.items():
            data = path.read_bytes()
            manifest["files"][name] = fingerprint(data)
            archive.writestr(name, data)
        write_json(root / "manifest.json", manifest)
        archive.writestr("manifest.json", (root / "manifest.json").read_bytes())


def verify(root):
    files = inventory(root)
    raw = (root / "manifest.json").read_bytes()
    manifest = json.loads(raw)
    if manifest["version"] != VERSION or files.keys() != manifest["files"].keys():
        raise ValueError("样例版本或文件清单不符")
    with zipfile.ZipFile(root / "baseline.zip") as archive:
        if (sorted(archive.namelist()) != sorted([*files, "manifest.json"])
                or archive.read("manifest.json") != raw):
            raise ValueError("备份清单不符")
        for name, path in files.items():
            expected = manifest["files"][name]
            if fingerprint(archive.read(name)) != expected or fingerprint(path.read_bytes()) != expected:
                raise ValueError(f"工作文件或备份有变更 {name}")
    return len(files)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("create", "verify"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    root = args.directory.absolute()
    try:
        if args.action == "create":
            create(root)
        print(f"{VERSION} · {verify(root)} files verified · {root}")
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
