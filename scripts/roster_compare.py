#!/usr/bin/env python3
"""From grade/: python3 scripts/roster_compare.py NEW_OUTPUT_ROOT
Run a single process per mode. Linux only, no sibling workloads while timing.
"""
from pathlib import Path
import argparse, hashlib, json, os, resource, shutil, subprocess, time

MIB = 1024**2
CORES = len(os.sched_getaffinity(0))

def sample(pid):
    # RSS uses VmRSS in /proc/PID/status. Summing RSS can double count
    # mapped libraries, and an external child may finish between samples.
    path = Path('/proc')/str(pid)
    own = peak = 0
    try:
        for line in (path/'status').read_text().splitlines():
            if line.startswith('VmRSS:'):
                own = int(line.split()[1])*1024
            if line.startswith('VmHWM:'):
                peak = int(line.split()[1])*1024
    except (FileNotFoundError, ProcessLookupError):
        return 0,0,0,0,None
    kids = set()
    try:
        for entry in (path/'task').iterdir():
            try:
                kids.update((entry/'children').read_text().split())
            except (FileNotFoundError, ProcessLookupError):
                continue
    except (FileNotFoundError, ProcessLookupError):
        pass
    # PSS apportions shared pages. Samples are sequential, not atomic.
    try:
        lines = (path/'smaps_rollup').read_text().splitlines()
        pss = next((int(line.split()[1])*1024 for line in lines if line.startswith('Pss:')), None)
    except OSError:
        pss = None
    children = observed = 0
    for kid in kids:
        _, _, combined, count, child_pss = sample(kid)
        if pss is None or child_pss is None:
            pss = None
        else:
            pss += child_pss
        children += combined
        observed += count + 1
    return own,peak,own+children,observed,pss

def measure(exe, base, mode, env, monitor=True):
    command = [str(exe), str(base/mode), mode]
    pss_samples = pss_with_children = peak_pss = 0
    rss = hwm = tree = concurrent_children = samples = 0
    with (base/(mode+'.stdout')).open('wb') as out, (base/(mode+'.stderr')).open('wb') as err:
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        start = time.perf_counter()
        with subprocess.Popen(command, env=env, stdout=out, stderr=err) as proc:
            if not monitor:
                proc.wait()
            while monitor and proc.poll() is None:
                own, high, combined, observed, pss = sample(proc.pid)
                if pss is not None:
                    pss_samples += 1
                    pss_with_children += int(observed > 0)
                    peak_pss = max(peak_pss, pss)
                rss = max(rss, own)
                hwm = max(hwm, high)
                tree = max(tree, combined)
                concurrent_children = max(concurrent_children, observed)
                samples += 1
                time.sleep(.003)
        elapsed = time.perf_counter()-start
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        if proc.returncode:
            raise RuntimeError(f'{mode} failed ({proc.returncode}), see {err.name}')
    user = after.ru_utime-before.ru_utime
    system = after.ru_stime-before.ru_stime
    cpu = user+system
    result = dict(mode=mode,elapsed_s=elapsed,user_s=user,system_s=system,cpu_with_waited_children_s=cpu,
                avg_pct_single_core=100*cpu/elapsed,avg_pct_all_cores=100*cpu/(elapsed*CORES),
                cpu_ms_per_unit=1000*cpu/500,units_per_s=500/elapsed,worker_hwm_sampled_mib=hwm/MIB,
                worker_rss_max_sampled_mib=rss/MIB,tree_rss_max_sampled_mib=tree/MIB,
                tree_pss_max_sampled_mib=peak_pss/MIB if pss_samples else None,
                pss_samples=pss_samples,pss_with_children=pss_with_children,
                max_concurrent_children_observed=concurrent_children,samples=samples)

    if not monitor:
        for key in ('worker_hwm_sampled_mib', 'worker_rss_max_sampled_mib',
                    'tree_rss_max_sampled_mib', 'max_concurrent_children_observed'):
            result[key] = None
    return result


EXPECTED = [f'{i:04}.jpg' for i in range(1, 501)]


def jpeg_paths(directory):
    paths = sorted(p for p in directory.iterdir() if p.suffix.lower() in {'.jpg', '.jpeg'})
    if [p.name for p in paths] != EXPECTED:
        raise ValueError(f'{directory} needs exactly 0001.jpg..0500.jpg')
    return paths


def compare_jpeg(a, b):
    from PIL import Image, JpegImagePlugin
    with Image.open(a) as left, Image.open(b) as right:
        for image in (left, right):
            image.load()
            if (image.format != 'JPEG' or image.mode != 'RGB'
                    or JpegImagePlugin.get_sampling(image) != 0):
                raise ValueError(f'Invalid JPEG profile: {image.filename}')
        if (left.size != right.size or left.quantization != right.quantization
                or left.tobytes() != right.tobytes()):
            raise ValueError(f'Decoded pixels or profile differ: {a} and {b}')


def validate(base, modes):
    from PIL import Image, JpegImagePlugin
    expected = EXPECTED
    reference = modes[0]
    hashes = {}
    dims = {}
    checks = {}
    for mode in modes:
        paths = jpeg_paths(base/mode)
        hashes[mode] = {}
        dims[mode] = {}
        size = 0
        sampling = set()
        for p in paths:
            with Image.open(p) as im:
                im.load()
                if im.format != 'JPEG' or im.mode != 'RGB':
                    raise ValueError(f'not an RGB JPEG: {p}')
                sampling.add(JpegImagePlugin.get_sampling(im))
                dims[mode][p.name] = im.size
            hashes[mode][p.name] = hashlib.sha256(p.read_bytes()).hexdigest()
            size += p.stat().st_size
        checks[mode] = dict(count=len(paths),size_bytes=size,sampling_codes=sorted(sampling),
                            distinct_hashes=len(set(hashes[mode].values())),
                            different_dimensions=[p for p in expected if dims[mode][p]!=dims[reference][p]],
                            changed_sha256=[p for p in expected if hashes[mode][p]!=hashes[reference][p]])
    if 'direct' in modes:
        for name in expected:
            compare_jpeg(base/'turbo'/name, base/'direct'/name)
        checks['direct']['matching_rgb_vs_cli'] = len(expected)
        checks['direct']['matching_files_vs_cli'] = sum(
            hashes['direct'][name] == hashes['turbo'][name] for name in expected)
    (base/'sha256.json').write_text(json.dumps(hashes,indent=2))
    return checks

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('destination',type=Path)
    parser.add_argument('--exe',type=Path,default=Path('target/release/examples/roster_batch'))
    parser.add_argument('--no-turbo',action='store_true')
    parser.add_argument('--direct', action='store_true', help='Compare embedded TurboJPEG with cjpeg')
    parser.add_argument('--reverse', action='store_true', help='Reverse execution order only')
    parser.add_argument('--pair', action='store_true', help='Only cjpeg and embedded TurboJPEG')
    parser.add_argument('--no-monitor', action='store_true', help='Skip /proc polling')
    args=parser.parse_args()
    if args.pair:
        args.direct = True
    if args.direct and args.no_turbo:
        parser.error('--direct requires the cjpeg reference')
    base=args.destination.resolve()
    exe=args.exe.resolve(strict=True)
    env=os.environ.copy()
    modes=['original','grouped']
    if not args.no_turbo:
        cjpeg=Path(env.get('CJPEG') or shutil.which('cjpeg') or 'cjpeg').resolve(strict=True)
        env['CJPEG']=str(cjpeg)
        modes.append('turbo')
    if args.direct:
        modes.append('direct')
    if args.pair:
        modes = ['turbo', 'direct']
    base.mkdir(parents=True,exist_ok=False)
    report=dict(logical_cores=CORES,binary_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                cjpeg=env.get('CJPEG'),reference=modes[0],monitor=not args.no_monitor,timings={})
    for mode in (reversed(modes) if args.reverse else modes):
        result=measure(exe,base,mode,env,monitor=not args.no_monitor)
        result['batch'] = json.loads((base/(mode+'.stdout')).read_text())
        print(json.dumps(result),flush=True)
        report['timings'][mode]=result
        (base/'report.json').write_text(json.dumps(report,indent=2))
    checks=validate(base,modes)
    report['verification']=checks
    (base/'report.json').write_text(json.dumps(report,indent=2))
    if ('grouped' in checks and checks['grouped']['changed_sha256']) or any(c['different_dimensions'] or c['sampling_codes'] != [0] for c in checks.values()):
        raise SystemExit('Validation failed. See report.json for IDs.')
    print('Validated 500 IDs per mode. See',base/'report.json')

if __name__=='__main__':
    main()
