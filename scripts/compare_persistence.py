"""Linux only. Compare replay of the same encoded JPEGs in balanced order."""
import argparse
import hashlib
import json
from pathlib import Path
import resource
import subprocess
import time


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('destination', type=Path)
    args = parser.parse_args()
    exe = Path('target/release/examples/persistence').resolve(strict=True)
    reference = {p.name: digest(p) for p in args.source.glob('*.jpg')}
    count = len(reference)
    if not count or set(reference) != {f'{i:04}.jpg' for i in range(1, count + 1)}:
        parser.error('expected consecutive JPEG IDs starting at 0001')
    root = args.destination
    root.mkdir()
    modes = [('blob', 1), ('blob', 8), ('files', 1), ('files', 8)]
    results = []
    for run in range(6):
        order = modes if run % 2 == 0 else modes[::-1]
        for mode, batch in order:
            out = root / f'{run}-{mode}-{batch}'
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            start = time.perf_counter()
            result = subprocess.check_output(
                [exe, args.source, out, mode, str(batch), str(count)], text=True)
            elapsed = time.perf_counter() - start
            after = resource.getrusage(resource.RUSAGE_CHILDREN)
            row = json.loads(result)
            row.update(run=run, wall_s=elapsed,
                       cpu_s=(after.ru_utime + after.ru_stime -
                              before.ru_utime - before.ru_stime),
                       output_blocks=after.ru_oublock - before.ru_oublock)
            subprocess.run([exe, 'recover', out], check=True)
            if {p.name: digest(p) for p in out.glob('*.jpg')} != reference:
                raise ValueError(f'output mismatch in {out}')
            results.append(row)
            (root / 'results.json').write_text(json.dumps(results, indent=2))
            print(run, mode, batch, row['elapsed_us'], flush=True)


if __name__ == '__main__':
    main()
