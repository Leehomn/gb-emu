"""固定帧验收与单色复核的边界测试。"""
import tempfile
import zipfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import batch_probe_gba as batch


class ProbeTest(unittest.TestCase):
    def check_frames(self, frames, scanout=None, compat=False):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            args = SimpleNamespace(compat_handoff=compat, compare_scanout=scanout is not None, exe="gba", frames=1000, out=out, script=None, timeout=120)

            def run(cmd, **kwargs):
                self.assertEqual("--compat-handoff" in cmd, compat)
                value = frames[int(cmd[3])]
                if value is None:
                    return SimpleNamespace(returncode=1, stderr=b"Unmapped")
                data = bytes([value % 256]) * (240 * 160 * 3)
                if value == 2:
                    data = b"RGB" + data[3:]
                cmd[4].write_bytes(batch.HEADER + data)
                if scanout is not None:
                    path = cmd[cmd.index("--scanout") + 1]
                    path.parent.mkdir(exist_ok=True)
                    pixels = bytearray(240 * 160 * 3)
                    if scanout[int(cmd[3])] == 2:
                        pixels[0] = 1
                    path.write_bytes(batch.HEADER + pixels)
                return SimpleNamespace(returncode=0, stdout="已应用开场兼容补丁 测试".encode() if compat else b"")

            with patch.object(batch.subprocess, "run", side_effect=run) as fake:
                results = batch.review(1, out / "样本.gba", args, out)
            self.assertEqual(fake.call_count, len(frames))
            self.assertEqual(len(list(out.glob("*.ppm"))), sum(v is not None for v in frames.values()))
            return results if scanout is not None else results[0]

    def test_compat_is_explicit_and_marked_in_both_reports(self):
        self.assertNotIn("开场兼容补丁", self.check_frames({1000: 2})[1])
        for status, row, _ in self.check_frames({1000: 2}, {1000: 2}, compat=True):
            self.assertEqual(status, "成功")
            self.assertIn("已应用开场兼容补丁 测试", row)

    def test_scanout_only_retry_and_independent_verdict(self):
        preview, screen = self.check_frames(
            {1000: 2, 1010: 0, 1200: 0, 1800: 0, 2400: 0},
            {1000: 0, 1010: 0, 1200: 2, 1800: 2, 2400: 2})
        self.assertEqual((preview[0], preview[2]), ("成功", False))
        self.assertEqual((screen[0], screen[2]), ("单色黑", True))

    def test_missing_scanout_does_not_reuse_preview(self):
        group, _, _ = batch.assess(Path("不存在的画面.ppm"), 1, Path("样本.gba"), 0, "", "", 0)
        self.assertEqual(group, "无截图")

    def test_only_nonempty_member_is_selected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "样本.zip"
            with zipfile.ZipFile(source, "w") as archive:
                archive.writestr("tmp/占位.gba", b"")
                archive.writestr("正常.GBA", b"test")
            self.assertEqual(batch.unpack(source, root, {}).read_bytes(), b"test")

    def test_reject_empty_or_multiple_images(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for data in [(b"",), (b"1", b"2")]:
                source = root / "无效.zip"
                with zipfile.ZipFile(source, "w") as archive:
                    for i, payload in enumerate(data):
                        archive.writestr(f"{i}.gba", payload)
                with self.assertRaises(ValueError):
                    batch.unpack(source, root, {})

    def test_wrong_archive_fingerprint_is_rejected(self):
        with self.assertRaises(ValueError):
            batch.recover_fzero(b"x" * 7_204_136)

    def test_no_retry_on_pass_or_fault(self):
        self.assertEqual(self.check_frames({1000: 2})[0], "成功")
        self.assertEqual(self.check_frames({1000: None})[0], "Fault::Unmapped")

    def test_keep_white_baseline(self):
        group, row, recovered = self.check_frames({1000: 255, 1010: 0, 1200: 2, 1800: 2, 2400: 2})
        self.assertEqual(group, "单色白")
        self.assertIn("| 1 | 否 |", row)
        self.assertTrue(recovered)

    def test_late_recovery_keeps_original_failure(self):
        group, row, restored = self.check_frames({1000: 0, 1010: 0, 1200: 0, 1800: 2, 2400: 2})
        self.assertEqual(group, "单色黑")
        self.assertIn("| 1 | 否 |", row)
        self.assertIn("2400帧 2色", row)
        self.assertTrue(restored)

    def test_one_good_frame_or_fault_is_insufficient(self):
        for samples in [(0, 0, 0, 2), (2, 2, None, 2), (2, 2, 2, 0), (2, 2, 2, None)]:
            self.assertFalse(self.check_frames(dict(zip((1000, 1010, 1200, 1800, 2400), (0, *samples))))[2])


if __name__ == "__main__":
    unittest.main()
