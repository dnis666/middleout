import collections
import struct
import sys
import zlib


def records(filename):
    with open(filename, 'rb') as f:
        header = f.read(32)
        magic, width, height, rate, group, count = struct.unpack('<8sIIIIQ', header)
        if magic not in (b'MOUT\3RGB', b'MOUT\4RGB') or count > 1_000_000:
            raise ValueError('invalid stereo file')
        index = f.read(8 * (count + 1))
        if zlib.crc32(header + index) != struct.unpack('<I', f.read(4))[0]:
            raise ValueError('invalid stereo index')
        offsets = struct.unpack(f'<{count + 1}Q', index)
        yield width, height, rate, group, count, offsets[0]
        for i in range(count):
            if f.tell() != offsets[i]:
                raise ValueError('bad pair offset')
            for _ in range(2):
                mode, size, _ = struct.unpack('<BII', f.read(9))
                f.seek(size, 1)
                yield mode, 9 + size
        if f.tell() != offsets[-1] or f.tell() != f.seek(0, 2):
            raise ValueError('bad archive length')


old, new = (records(file) for file in sys.argv[1:3])
info = next(old)
if info != next(new):
    raise ValueError('mismatched video headers')
counts = collections.Counter()
totals = [info[-1], info[-1]]
for (mode1, size1), (mode2, size2) in zip(old, new, strict=True):
    result = 'win' if size2 < size1 else 'tie' if size2 == size1 else 'regression'
    counts[mode1, mode2, result] += 1
    totals[0] += size1
    totals[1] += size2
for key, count in sorted(counts.items()):
    print(*key, count)
print('Complete bytes', *totals)
