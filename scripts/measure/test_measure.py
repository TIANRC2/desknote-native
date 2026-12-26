from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import build
import measure


def rounds(role, values, scene="blank"):
    def record(index, value):
        readings = [dict(elapsed=30 + 5 * n, exit=0, raw=[f"Footprint: {v} MB"])
                    for n, v in enumerate([value + 1, value - 1, value])]
        return dict(role=role, build=role, scene=scene, samples=readings, time=str(index),
                    process=[index, role + scene], conditions={"machine": "lab"}, invalid=None)

    return [record(i, x) for i, x in enumerate(values)]


def compare(data):
    return measure.compare(data, {"old": "old", "new": "new"})


class Build(unittest.TestCase):
    def test_baseline_tag_is_pinned(self):
        self.assertEqual(build.revision("old"), build.BASE)
        with patch("build.output", return_value="other"):
            with self.assertRaises(ValueError):
                build.revision("old")

    @patch("build.output", side_effect=[build.BASE, " M Cargo.toml"])
    def test_cannot_measure_uncommitted_new_checkout(self, _):
        with self.assertRaises(ValueError):
            build.revision("new")

    @patch("build.sys.platform", "linux")
    def test_unsupported_host_does_not_create_files(self):
        with patch.object(Path, "mkdir") as mkdir, self.assertRaises(ValueError):
            build.build("old", Path("synthetic"))
        mkdir.assert_not_called()


class Samples(unittest.TestCase):
    def test_only_current_footprint(self):
        text = "  Physical footprint: 1.5 GiB\nPhysical footprint (peak): 20 GiB"
        self.assertEqual(measure.parse_footprint(text), 1536 * 1024**2)
        self.assertEqual(measure.parse_footprint("Footprint: 128 KB (4096 bytes per page)"), 131072)
        for text in ("RSS 100 KB", "Footprint: 100", "Physical footprint (peak): 1.0M",
                     "Footprint: 0 MB", "Footprint: 1 KB\nFootprint: 2 KB"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                measure.parse_footprint(text)

    @patch("measure.time.sleep")
    @patch("measure.time.monotonic", side_effect=[0, 0, 30, 31, 35, 36, 40])
    @patch("measure.identity", return_value=[42, "started"])
    @patch("measure.subprocess.run")
    def test_collection_keeps_only_readings(self, run, identity, monotonic, sleep):
        record = dict(process=[42, "started"], samples=[])
        run.return_value = subprocess.CompletedProcess([], 0, "Path: hidden\nFootprint: 1 MB", "")
        measure.collect(record, Path("test"))
        self.assertEqual([s["elapsed"] for s in record["samples"]], [30, 35, 40])
        self.assertNotIn("hidden", str(record))
        self.assertEqual(identity.call_count, 6)

    @patch("measure.identity", return_value=[42, "restarted"])
    @patch("measure.time.sleep")
    def test_restart_aborts_sampling(self, *_):
        with patch("measure.subprocess.run") as run, self.assertRaises(ValueError):
            measure.collect(dict(process=[42, "started"]), Path("test"))
        run.assert_not_called()


class Comparison(unittest.TestCase):
    def test_separate_scenes_and_medians(self):
        data = rounds("old", [99, 98, 100, 101, 110]) + rounds("new", [70] * 5)
        data += rounds("old", [100] * 5, "background") + rounds("new", [71] * 5, "background")
        result = compare(data)
        self.assertEqual(result["blank"]["old"]["median"], 100 * 1024**2)
        self.assertEqual(result["blank"]["reduction_percent"], 30)
        self.assertEqual(result["blank"]["status"], "达到 30%")
        self.assertEqual(result["background"]["status"], "未达到 30%")

    def test_noise_and_missing_rounds(self):
        data = rounds("old", [70, 98, 100, 101, 110]) + rounds("new", [70] * 5)
        self.assertIn("未证实", compare(data)["blank"]["status"])
        data[1]["invalid"] = "interrupted"
        result = compare(data)
        self.assertNotIn("reduction_percent", result["blank"])
        self.assertEqual(result["invalid"], [["1", "interrupted"]])

    def test_cannot_mix_rounds(self):
        for key, value in (("conditions", {}), ("build", "other"), ("process", [1, "oldblank"]),
                           ("samples", [])):
            data = rounds("old", [100] * 5)
            data[0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                compare(data)
        with self.assertRaises(ValueError):
            compare(rounds("old", [100] * 6))
        for key, value in (("elapsed", 45), ("exit", 1)):
            data = rounds("old", [100] * 5)
            data[0]["samples"][0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                compare(data)


if __name__ == "__main__":
    unittest.main()
