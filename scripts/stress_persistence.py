"""Linux fault tests for the isolated persistence example. No device changes."""
import os
from pathlib import Path
import resource
import signal
import sqlite3
import subprocess
import tempfile
import time

EXE = Path('target/release/examples/persistence').resolve(strict=True)


def rejected(job):
    result = subprocess.run([EXE, 'recover', job], capture_output=True)
    if result.returncode != 1:
        raise AssertionError(result)


def confirmed(job):
    with sqlite3.connect(f'file:{job}/job.sqlite?mode=ro', uri=True) as db:
        return db.execute('SELECT id FROM units WHERE done=1 ORDER BY id').fetchall()


def cap_file_size():
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
    resource.setrlimit(resource.RLIMIT_FSIZE, (131072, 131072))


def run(root, mode):
    source = root / 'input'
    source.mkdir()
    first = source / '0001.jpg'
    first.write_bytes(b'a' * 262144)
    # The writer must wake on producer failure, keeping the previous checkpoint.
    missing = root / 'missing'
    result = subprocess.run([EXE, source, missing, mode, '1', '2'],
                            capture_output=True, timeout=10)
    assert result.returncode == 1 and b'NotFound' in result.stderr, result
    assert confirmed(missing) == [(1,)]
    rejected(missing)

    short = root / 'short'
    # A failed writer must also unblock a producer sending the second unit.
    second = source / '0002.jpg'
    second.write_bytes(b'next')
    result = subprocess.run([EXE, source, short, mode, '1', '2'],
                            preexec_fn=cap_file_size, capture_output=True, timeout=10)
    second.unlink()
    assert result.returncode == 1 and b'File too large' in result.stderr, result
    assert (short / '.0001.jpg.pending').stat().st_size == 131072
    assert not confirmed(short) and not (short / '0001.jpg').exists()
    rejected(short)

    # Block the producer at the next input after the first durable group.
    os.mkfifo(source / '0002.jpg')
    killed = root / 'killed'
    with subprocess.Popen([EXE, source, killed, mode, '1', '2']) as child:
        try:
            deadline = time.monotonic() + 10
            while not ((killed / '0001.jpg').exists() and confirmed(killed) == [(1,)]):
                if time.monotonic() >= deadline or child.poll() is not None:
                    raise RuntimeError('first checkpoint unavailable')
                time.sleep(.01)
        finally:
            child.kill()
    assert child.returncode == -signal.SIGKILL
    rejected(killed)
    assert confirmed(killed) == [(1,)] and (killed / '0001.jpg').read_bytes() == first.read_bytes()

    conflict = root / 'collision'
    result = subprocess.run([EXE, source, conflict, mode, '1', '1'],
                            env={**os.environ, 'GRADE_STOP': 'staged'})
    assert result.returncode == 73
    outside = root / 'outside'
    (conflict / '0001.jpg').symlink_to(outside)
    rejected(conflict)
    assert not outside.exists() and not confirmed(conflict)
    assert (conflict / '.0001.jpg.pending').read_bytes() == first.read_bytes()


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('assertions required')
    for mode in ('files', 'pipeline'):
        with tempfile.TemporaryDirectory() as directory:
            run(Path(directory), mode)
    print('Short write, SIGKILL and destination collision tests passed.')
