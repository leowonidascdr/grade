"""Compare complete JPEG batches outside the measured rendering process."""
import argparse
from pathlib import Path
from PIL import Image, ImageChops, JpegImagePlugin


def compare(reference, candidate):
    names = {p.name for p in reference.glob('*.jpg')}
    if not names or names != {p.name for p in candidate.glob('*.jpg')}:
        raise ValueError('missing or unexpected JPEGs')
    for name in sorted(names):
        with Image.open(reference / name) as a, Image.open(candidate / name) as b:
            for image in (a, b):
                if (image.format != 'JPEG' or image.mode != 'RGB'
                        or JpegImagePlugin.get_sampling(image) != 0):
                    raise ValueError(f'expected RGB 4:4:4 JPEG at {name}')
            if (a.size != b.size or a.quantization != b.quantization
                    or a.info.get('dpi') != b.info.get('dpi')
                    or ImageChops.difference(a, b).getbbox() is not None):
                raise ValueError(f'JPEG mismatch at {name}')
    print(f'{len(names)} JPEGs matched in RGB, dimensions, density and quantization.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reference', type=Path)
    parser.add_argument('candidate', type=Path)
    args = parser.parse_args()
    compare(args.reference, args.candidate)
