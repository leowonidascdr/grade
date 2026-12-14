"""Regression cases for the local RGB print proof."""
import io
import unittest
import tempfile
from pathlib import Path
from check_jpeg_strips import compare

from PIL import Image
from print_proof import insert_icc, verify_pair


class PrintProofTest(unittest.TestCase):
    def setUp(self):
        buffer = io.BytesIO()
        Image.new("RGB", (37, 83), (45, 98, 10)).save(
            buffer, "JPEG", quality=90, subsampling=0, dpi=(300, 300))
        self.raw = buffer.getvalue()

    def test_exact_scan_and_metadata(self):
        data = b"test-only APP2 payload"
        tagged = insert_icc(self.raw, data)
        verify_pair(self.raw, tagged, data)
        self.assertEqual(self.raw, tagged[:20] + tagged[38 + len(data):])
        with self.assertRaises(ValueError):
            insert_icc(tagged, data)
        with self.assertRaises(ValueError):
            verify_pair(self.raw, tagged, b"other")

    def test_batch_check_rejects_an_icc_change_even_with_identical_pixels(self):
        with tempfile.TemporaryDirectory() as root:
            a = Path(root) / "reference"
            b = Path(root) / "candidate"
            a.mkdir()
            b.mkdir()
            (a / "0001.jpg").write_bytes(self.raw)
            (b / "0001.jpg").write_bytes(insert_icc(self.raw, b"test-only APP2 payload"))
            with self.assertRaises(ValueError):
                compare(a, b)

    def test_invalid_inputs(self):
        for profile in (b"", bytes(65520)):
            with self.assertRaises(ValueError):
                insert_icc(self.raw, profile)
        with self.assertRaises(ValueError):
            insert_icc(b"invalid", b"test")
        with self.assertRaises(ValueError):
            insert_icc(self.raw[:13] + bytes(5) + self.raw[18:], b"test")


if __name__ == "__main__":
    unittest.main()
