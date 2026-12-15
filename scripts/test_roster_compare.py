import tempfile
import unittest
from pathlib import Path

from PIL import Image
from roster_compare import compare_jpeg, jpeg_paths


class FidelityTest(unittest.TestCase):
    def test_missing_and_unexpected_ids(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root)
            for i in range(1, 500):
                (directory / f'{i:04}.jpg').touch()
            with self.assertRaises(ValueError):
                jpeg_paths(directory)
            (directory / '0500.jpg').touch()
            self.assertEqual(len(jpeg_paths(directory)), 500)
            (directory / '0501.JPEG').touch()
            with self.assertRaises(ValueError):
                jpeg_paths(directory)

    def test_compare_pixels_and_profile_independently_of_metadata(self):
        with tempfile.TemporaryDirectory() as root:
            a = Path(root) / 'a.jpg'
            b = Path(root) / 'b.jpg'
            sample = Image.new('RGB', (17, 13), 'red')
            sample.save(a, quality=90, subsampling=0)
            sample.save(b, quality=90, subsampling=0, dpi=(300, 300))
            self.assertNotEqual(a.read_bytes(), b.read_bytes())
            compare_jpeg(a, b)
            sample.save(b, quality=90, subsampling=0, optimize=True)
            self.assertNotEqual(a.read_bytes(), b.read_bytes())
            compare_jpeg(a, b)
            for color, size, sampling, quality in [
                ('blue', (17, 13), 0, 90),
                ('red', (13, 17), 0, 90),
                ('red', (17, 13), 2, 90),
                ('red', (17, 13), 0, 89),
            ]:
                with self.subTest(color=color, size=size, sampling=sampling, quality=quality):
                    Image.new('RGB', size, color).save(b, quality=quality, subsampling=sampling)
                    with self.assertRaises(ValueError):
                        compare_jpeg(a, b)
            b.write_bytes(a.read_bytes()[:-20])
            with self.assertRaises(OSError):
                compare_jpeg(a, b)


if __name__ == '__main__':
    unittest.main()
