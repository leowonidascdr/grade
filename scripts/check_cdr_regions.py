"""Verify every decoded RGB pixel using independent full-render name and number regions.

Both CSVs must refer to the same template, size and settings. The split must lie
between the fields on an 8-pixel boundary (JPEG 4:4:4) in both batches.
"""
import argparse
import hashlib
from pathlib import Path
from PIL import Image, JpegImagePlugin


def regions(csv, directory, split, dpi):
    header, *rows = csv.read_text(encoding='utf-8').splitlines()
    if header != 'Nome;Numero' or not rows or len(list(directory.glob('*.jpg'))) != len(rows):
        raise ValueError(f'wrong input or count in {csv}')
    for i, row in enumerate(rows, 1):
        name, number = row.split(';')
        path = directory / f'{i:04}.jpg'
        with Image.open(path) as image:
            if image.mode != 'RGB' or image.format != 'JPEG' or JpegImagePlugin.get_sampling(image) != 0:
                raise ValueError(f'incompatible JPEG {path}')
            if dpi and image.info.get('dpi') != (dpi, dpi):
                raise ValueError(f'incorrect density {path}')
            w, h = image.size
            if split % 8 or not 0 < split < h:
                raise ValueError('invalid split')
            def signature(y0, y1):
                return image.size, hashlib.sha256(image.crop((0, y0, w, y1)).tobytes()).digest()
            yield path, name, number, signature(0, split), signature(split, h)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reference_csv', type=Path)
    parser.add_argument('reference_dir', type=Path)
    parser.add_argument('csv', type=Path)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--split', type=int, required=True)
    parser.add_argument('--dpi', type=int, required=True)
    args = parser.parse_args()
    names, numbers = {}, {}
    for path, name, number, upper, lower in regions(args.reference_csv, args.reference_dir, args.split, None):
        if names.setdefault(name, upper) != upper or numbers.setdefault(number, lower) != lower:
            raise ValueError(f'inconsistent reference {path}')
    pairs = set()
    count = 0
    for path, name, number, upper, lower in regions(args.csv, args.directory, args.split, args.dpi):
        if names.get(name) != upper or numbers.get(number) != lower:
            raise ValueError(f'unexpected or unverified pixels in {path}')
        pairs.add((upper, lower))
        count += 1
    print(f'{count} complete images matched by region, {len(pairs)} distinct RGB results')


if __name__ == '__main__':
    main()
