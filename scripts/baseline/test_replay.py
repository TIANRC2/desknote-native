import json
from pathlib import Path
import re
import struct
import tempfile
import unittest
import zipfile
import zlib

import replay


class ReplayTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        output = tempfile.TemporaryDirectory()
        cls.addClassCleanup(output.cleanup)
        cls.root = Path(output.name) / "测 试"
        replay.create(cls.root)
        cls.notes = cls.root / "notes"
        cls.data = cls.root / replay.DATA
        cls.cache = cls.data / "files"

    def test_snapshot_and_backup_detect_edits_and_refuse_overwrite(self):
        count = replay.verify(self.root)
        self.assertGreater(count, 205)
        with self.assertRaises(FileExistsError):
            replay.create(self.root)
        note = self.notes / "T02.html"
        note.write_bytes(b"modified")
        with self.assertRaises(ValueError):
            replay.verify(self.root)
        with zipfile.ZipFile(self.root / "baseline.zip") as backup:
            note.write_bytes(backup.read("notes/T02.html"))
        self.assertEqual(replay.verify(self.root), count)

    def test_cache_and_mixed_note(self):
        self.assertEqual(replay.key_for(b"hello"), "a430d84680aabd0b")
        for path in self.cache.iterdir():
            self.assertEqual(path.name, replay.key_for(path.read_bytes()))
        note = self.notes / "T02.html"
        html = note.read_text(encoding="utf-8")
        self.assertIn("😀e\u0301", html)
        self.assertIn("<br>", html)
        self.assertIn("<p></p>", html)
        image, report, log = replay.REF.findall(html)
        self.assertTrue((self.cache / image).read_bytes().startswith(b"\x89PNG"))
        self.assertTrue((self.cache / report).read_bytes().startswith(b"%PDF"))
        self.assertEqual((self.cache / log).read_text(encoding="utf-8"), "合成日志\n")
        for key, size in re.findall(r'data-file="(\w+)"[^>]*data-size="(\d+)"', html):
            self.assertEqual((self.cache / key).stat().st_size, int(size))
        index = json.loads((self.data / "attachments.json").read_bytes())
        self.assertEqual(index["notes"][str(note).replace("/", "\\").lower()],
                         {image: 1, report: 1, log: 1})

    def test_six_large_images_are_decodable_rgb_and_rgba(self):
        keys = replay.REF.findall((self.notes / "T05.html").read_text(encoding="utf-8"))
        self.assertEqual(len(set(keys)), 6)
        modes = []
        for key in keys:
            data = (self.cache / key).read_bytes()
            w, h, depth, mode = struct.unpack(">IIBB", data[16:26])
            self.assertEqual((w, h, depth), (3000, 2000, 8))
            modes.append(mode)
            pixels = zlib.decompress(data[41:-16])  # single IDAT after IHDR
            self.assertEqual(len(pixels), h * (1 + w * (4 if mode == 6 else 3)))
            if mode == 6:
                self.assertLess(pixels[4], 255)
        self.assertEqual(modes, [6, 2] * 3)

    def test_overview_limits(self):
        candidates = [path for path in (self.notes / "T07").iterdir()
                      if path.is_file() and path.suffix.lower() in (".htm", ".html")]
        self.assertEqual(len(candidates), 205)
        boundary = sorted(candidates)[200].read_text(encoding="utf-8")
        self.assertEqual(boundary[3:].index("界外检索词"), 320)
        self.assertGreater(sorted(candidates)[201].read_bytes().index("字节外检索词".encode()), 256 * 1024)

    def test_custom_cache_reference_and_corrupt_copies(self):
        profile = self.root / "T08"
        data = profile / replay.DATA
        settings = json.loads((data / "settings.json").read_bytes())
        self.assertEqual(settings["desknote.attachmentMode"], "reference")
        index = json.loads((data / "attachments.json").read_bytes())
        self.assertEqual(sum(Path(p).exists() for p in index["links"].values()), 1)
        for key, path in index["links"].items():
            self.assertEqual(key, "link-" + replay.key_for(path.encode()))
        key, = [key for refs in index["notes"].values() for key, n in refs.items() if n == 2]
        source = (Path(settings["desknote.cacheDir"]) / key).read_bytes()
        self.assertEqual((profile / "相同 Cache" / key).read_bytes(), source)
        self.assertNotEqual((profile / "冲突 Cache" / key).read_bytes(), source)
        for path in (profile / "corrupt").iterdir():
            with self.assertRaises(json.JSONDecodeError):
                json.loads(path.read_bytes())

    def test_offline_update_manifests_and_delivery_order(self):
        note = (self.notes / "T09.html").read_text(encoding="utf-8")
        positions = [note.index(text) for text in ("说明 A", "报告.pdf", "<img", "说明 B")]
        self.assertEqual(positions, sorted(positions))
        manifests = list((self.root / "T10").glob("*.json"))
        self.assertEqual(len(manifests), 4)
        for path in manifests:
            entries = json.loads(path.read_bytes())["platforms"]
            for entry in entries.values():
                self.assertTrue(entry["url"].startswith("https://replay.invalid/"))


if __name__ == "__main__":
    unittest.main()
