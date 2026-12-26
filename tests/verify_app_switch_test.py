"""Exercise the app-switch verifier using synthetic frames and log messages."""
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

from PIL import Image, ImageDraw

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import verify_app_switch as replay


class SwitchTrace(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.a, self.b = self.root / "expected", self.root / "actual"
        self.log = self.root / "hilog"
        for folder in (self.a, self.b):
            folder.mkdir()
            for index in [1, 2]:
                image = Image.new("RGB", (256, 512), "white")
                draw = ImageDraw.Draw(image)
                draw.rectangle((8, 32, 240, 80), fill="blue")
                if index == 2:
                    draw.rectangle((60, 128, 115, 178), fill="black")
                image.save(folder / f"{index}.png")
        self.prefix = "12-26 01:02:03.100 42 56 I A0484D/example/HarmoniosSim: "
        self.logs = [self.prefix + msg for msg in [
            "BOOT_READY firstBoot=0 elapsedMs=19100 frames=11",
            "SimFps1s frames=8 fps=8.0 anim=8/18.3fps",
            "SimFps1s frames=30 fps=30.0",
            "SimMemStats#3 procs=23 VmRSS=3186MB(anon=123 file=3010)",
        ]]
        self.logs.append(self.prefix.replace("42 56", "142 56") + "SimMemStats#4 VmRSS=6000MB")
        self.log.write_text("\n".join(self.logs))

    def run_cli(self, *flags):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = replay.main([str(self.a), str(self.b), *flags])
        return status, json.loads(output.getvalue())

    def invalid(self, *flags):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
            self.run_cli(*flags)
        self.assertEqual(error.exception.code, 2)

    def test_clock_changes_are_ignored(self):
        path = self.b / "1.png"
        with Image.open(path) as img:
            ImageDraw.Draw(img).rectangle((0, 0, 255, 22), fill="red")
            img.save(path)
        self.assertEqual(self.run_cli()[0], 0)

    def test_stale_page_under_global_threshold(self):
        (self.b / "2.png").write_bytes((self.b / "1.png").read_bytes())
        status, result = self.run_cli()
        self.assertEqual(status, 1)
        self.assertLess(result["frames"][1]["mae"], 10)
        self.assertIn("closer_to_previous_page", result["frames"][1]["failures"])

    def test_blank_and_geometry(self):
        Image.new("RGB", (512, 256)).save(self.b / "2.png")
        status, result = self.run_cli()
        self.assertEqual(status, 1)
        self.assertEqual(set(result["frames"][1]["failures"]), {"blank", "geometry", "mismatch"})

    def test_missing_capture(self):
        (self.b / "1.png").rename(self.b / "wrong.png")
        self.invalid()

    def test_invalid_reference(self):
        Image.new("RGB", (256, 512)).save(self.a / "1.png")
        self.invalid()

    def test_reject_frozen_reference(self):
        (self.a / "2.png").write_bytes((self.a / "1.png").read_bytes())
        self.invalid()

    def test_reject_self_comparison(self):
        with self.assertRaises(ValueError):
            replay.verify(self.a, self.a, 10)

    def test_matching_pid_and_limits(self):
        status, report = self.run_cli("--hilog", str(self.log), "--pid", "42",
                                      "--max-boot-ms", "19100", "--max-rss-mb", "3186",
                                      "--min-median-fps", "19")
        self.assertEqual(status, 0)
        self.assertEqual(report["metrics"]["max_rss_mb"], 3186)
        self.assertEqual(report["metrics"]["median_window_fps"], 19)

    def test_limit_failure(self):
        status, report = self.run_cli("--hilog", str(self.log), "--pid", "42",
                                      "--max-boot-ms", "18000", "--max-rss-mb", "3150",
                                      "--min-median-fps", "20")
        self.assertEqual(status, 1)
        self.assertEqual(len(report["threshold_failures"]), 3)

    def test_missing_metrics_are_not_a_pass(self):
        self.invalid("--max-boot-ms", "40000")
        self.invalid("--hilog", str(self.log), "--pid", "43")
        self.invalid("--hilog", str(self.log), "--pid", "142", "--min-median-fps", "5")
        self.invalid("--max-mae", "nan")

    def check_guest(self, *events):
        self.log.write_text("\n".join(self.logs + [self.prefix + e for e in events]))
        return self.run_cli("--hilog", str(self.log), "--pid", "42", "--require-guest", "7")

    def test_fault_with_matching_frames(self):
        status, report = self.check_guest("VPM ready pid=7 exe=/Demo",
                                          "VPM fault pid=7 exe=/Demo reason=private",
                                          "VPM exited pid=7 exe=/Demo")
        self.assertEqual(status, 1)
        self.assertEqual(report["metrics"]["guest_failure"], "fault")
        self.assertNotIn("private", json.dumps(report))
        self.assertTrue(all(not f["failures"] for f in report["frames"]))
        self.assertEqual(self.run_cli("--hilog", str(self.log), "--pid", "42")[0], 0)

    def test_exit_even_before_ready_fails(self):
        status, report = self.check_guest("VPM exited pid=7 exe=/Demo")
        self.assertEqual(status, 1)
        self.assertEqual(report["metrics"]["guest_failure"], "exited")

    def test_other_guests_and_hosts_are_ignored(self):
        self.logs.append(self.prefix.replace("42 56", "142 56") + "VPM fault pid=7 exe=/Demo")
        self.logs.append(self.prefix.replace("HarmoniosSim", "HarmoniosGuest") + "VPM fault pid=7 exe=/Demo")
        status, report = self.check_guest("VPM ready pid=7 exe=/usr/libexec/xpcproxy",
                                          "VPM ready pid=7 exe=/Demo", "VPM fault pid=70 exe=/Demo")
        self.assertEqual(status, 0)
        self.assertIsNone(report["metrics"]["guest_failure"])

    def test_proxy_alone_is_not_app_startup(self):
        self.log.write_text("\n".join(self.logs + [self.prefix + "VPM ready pid=7 exe=/usr/libexec/xpcproxy"]))
        self.invalid("--hilog", str(self.log), "--pid", "42", "--require-guest", "7")
        self.invalid("--hilog", str(self.log), "--pid", "42", "--require-guest", "0")
        self.invalid("--require-guest", "7")

    def test_mixed_boot_log(self):
        with self.assertRaises(ValueError):
            replay.metrics(self.logs + [self.logs[0]], 42)


if __name__ == "__main__":
    unittest.main()