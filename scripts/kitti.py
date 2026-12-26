import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile
from concurrent.futures import ThreadPoolExecutor

from PIL import Image

DRIVE = '2011_09_30_drive_0018'
URL = f'https://s3.eu-central-1.amazonaws.com/avg-kitti/raw_data/{DRIVE}/{DRIVE}_sync.zip'
PREFIX = f'{DRIVE[:10]}/{DRIVE}_sync/'
CAMERAS = ['image_02', 'image_03']
TARGET = 5_500_000_000


def fetch(dest):
    headers = subprocess.check_output(['curl', '-fsSI', URL], text=True)
    fields = {k.lower(): v.strip() for k, v in
              (line.split(':', 1) for line in headers.splitlines() if ':' in line)}
    size = int(fields['content-length'])
    cache = dest / 'kitti.sparse'
    if cache.exists():
        return cache
    partial = dest / 'kitti.downloading'
    with partial.open('w+b') as fp:
        fp.truncate(size)

        def get(bounds):
            lo, hi = bounds
            response = subprocess.check_output([
                'curl', '-fsS', '--retry', '5', '--max-time', '240', '--range',
                f'{lo}-{hi-1}', '-H', 'If-Match: ' + fields['etag'], URL])
            if len(response) != hi-lo or os.pwrite(fp.fileno(), response, lo) != hi-lo:
                raise ValueError('incomplete range')

        get((size - (8 << 20), size))
        ranges = []
        with zipfile.ZipFile(partial) as z:
            offsets = sorted([x.header_offset for x in z.infolist()] + [z.start_dir])
            for camera in CAMERAS:
                entries = [x.header_offset for x in z.infolist()
                           if x.filename.startswith(f'{PREFIX}{camera}/') and not x.is_dir()]
                end = min(off for off in offsets if off > max(entries))
                block = 16 << 20
                ranges.extend((start, min(start+block, end))
                              for start in range(min(entries), end, block))
        with ThreadPoolExecutor(6) as pool:
            for i, _ in enumerate(pool.map(get, ranges), 1):
                if i % 20 == 0:
                    print(f'Camera ranges {i}/{len(ranges)}', flush=True)
    partial.rename(cache)
    return cache


def freeze(dest):
    dest.mkdir(exist_ok=True, parents=True)
    if shutil.disk_usage(dest).free < 40_000_000_000:
        raise OSError('Allow 40 GB for the source, both comparisons and FFV1')
    raw = dest / 'stereo.rgb'
    if raw.exists() or (dest / 'manifest.json').exists():
        raise FileExistsError('Choose a fresh directory for the frozen recording')
    cache = fetch(dest)
    with zipfile.ZipFile(cache) as z:
        def member(camera, i):
            return f'{PREFIX}{camera}/data/{i:010}.png'

        with Image.open(io.BytesIO(z.read(member(CAMERAS[0], 0)))) as first:
            w, h = first.size
        stride = w*h*6
        count = (TARGET + stride - 1)//stride
        stamps = [z.read(f'{PREFIX}{cam}/timestamps.txt').decode().splitlines()[:count]
                  for cam in CAMERAS]
        if any(len(t) != count or any(a >= b for a, b in zip(t, t[1:])) for t in stamps):
            raise ValueError('missing or non-monotonic camera timestamps')
        sha = hashlib.sha256()
        samples, seen = [], set()
        sizes = [0, 0]
        sample_ids = {0, count//2, count-10, count-1}
        print(f'{w} x {h}, {count} pairs, {count*stride} bytes', flush=True)
        with (dest / 'raw.partial').open('wb') as out:
            for i in range(count):
                hashes = []
                for view, cam in enumerate(CAMERAS):
                    png = z.read(member(cam, i))
                    sizes[view] += len(png)
                    with Image.open(io.BytesIO(png)) as img:
                        if (img.size != (w, h) or img.format != 'PNG' or
                                img.mode != 'RGB' or png[24:26] != bytes([8, 2])):
                            raise ValueError(f'non-native RGB8 at {cam} {i}')
                        pixels = img.tobytes()
                    digest = hashlib.sha256(pixels).hexdigest()
                    if digest in seen:
                        raise ValueError(f'duplicate raster at {cam} {i}')
                    seen.add(digest)
                    hashes.append(digest)
                    out.write(pixels)
                    sha.update(pixels)
                if i in sample_ids:
                    samples.append(dict(index=i, offset=i*stride, left=hashes[0], right=hashes[1]))
                if i % 250 == 0:
                    print('Decoded pair', i, flush=True)
    manifest = dict(source=URL, sequence=DRIVE+'_sync', cameras=CAMERAS, rectified=True,
                    authors='A. Geiger, P. Lenz, C. Stiller, R. Urtasun. KITTI',
                    license='https://creativecommons.org/licenses/by-nc-sa/3.0/',
                    width=w, height=h, frames=count, fps=10, first=0, last=count-1,
                    timestamps=[[t[0], t[-1]] for t in stamps],
                    layout='Each pair is a left then right top-down RGB24 raster, no padding',
                    original=count*stride, png_bytes=sum(sizes), per_camera=sizes,
                    sha256=sha.hexdigest(), unique_rasters=len(seen), samples=samples)
    (dest / 'raw.partial').rename(raw)
    raw.chmod(0o444)
    data = json.dumps(manifest, indent=2)
    (dest / 'manifest.json').write_text(data+'\n')
    print(data)


if __name__ == '__main__':
    freeze(Path(sys.argv[1]))
