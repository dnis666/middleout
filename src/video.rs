use crate::{ans, codec, invalid, predict};
#[cfg(not(target_arch = "wasm32"))]
use crate::{publish, Sizes};
use crc32fast::Hasher;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

const MAGIC: &[u8; 8] = b"MOUT\x04RGB";
const LEGACY: &[u8; 8] = b"MOUT\x03RGB";
const MAX_PAIRS: usize = 1_000_000;
const GROUP: usize = 4;
const VIEW_HEADER: usize = 9;

#[derive(Clone, Copy, Debug)]
pub struct VideoSpec {
    pub width: usize,
    pub height: usize,
    pub fps: u32,
    pub frames: usize,
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub temporal: bool,
    pub cross: bool,
    pub fast: bool,
}

impl VideoSpec {
    fn check(self) -> io::Result<Self> {
        if !(1..=16384).contains(&self.width)
            || !(1..=16384).contains(&self.height)
            || !(1..=1000).contains(&self.fps)
            || !(1..=MAX_PAIRS).contains(&self.frames)
            || predict::predicted_len(self.width, self.height, 2).is_none_or(|n| n >= 1 << 24)
        {
            return Err(invalid("invalid video dimensions, rate or frame count"));
        }
        Ok(self)
    }

    fn from_raw(file: &mut (impl Read + Seek), geometry: (usize, usize, u32)) -> io::Result<Self> {
        let (width, height, fps) = geometry;
        let mut spec = Self {
            width,
            height,
            fps,
            frames: 1,
        }
        .check()?;
        let bytes = file.seek(SeekFrom::End(0))?;
        file.rewind()?;
        let stride = spec.pair_size() as u64;
        if !bytes.is_multiple_of(stride) || bytes / stride > MAX_PAIRS as u64 {
            return Err(invalid(
                "expected a whole number of stereo pairs within the frame limit",
            ));
        }
        spec.frames = (bytes / stride) as usize;
        spec.check()
    }

    fn pair_size(self) -> usize {
        self.width * self.height * 6
    }

    pub(crate) fn original(self) -> u64 {
        self.pair_size() as u64 * self.frames as u64
    }

    fn header(self, group: usize) -> Vec<u8> {
        let mut buf = MAGIC.to_vec();
        for v in [
            self.width as u32,
            self.height as u32,
            self.fps,
            group as u32,
        ] {
            buf.extend(v.to_le_bytes());
        }
        buf.extend((self.frames as u64).to_le_bytes());
        buf
    }
}

fn prefix_size(frames: usize) -> usize {
    32 + (frames + 1) * 8 + 4
}

fn crc(id: u64, mode: u8, payload: &[u8], raw: &[u8]) -> u32 {
    let mut h = Hasher::new();
    h.update(&id.to_le_bytes());
    h.update(&[mode]);
    if mode != 0 {
        h.update(payload);
    }
    h.update(raw);
    h.finalize()
}

pub(crate) struct Video<R> {
    pub spec: VideoSpec,
    file: R,
    offsets: Vec<u64>,
    group: usize,
    legacy: bool,
    cached: Option<usize>,
    pub bytes_read: u64,
    pair: Vec<u8>,
}

fn le32(buf: &[u8]) -> u32 {
    u32::from_le_bytes(buf[..4].try_into().unwrap())
}

impl<R: Read + Seek> Video<R> {
    pub fn open(mut file: R) -> io::Result<Self> {
        let mut buf = vec![0; 32];
        file.read_exact(&mut buf)?;
        let legacy = &buf[..8] == LEGACY;
        if !legacy && &buf[..8] != MAGIC {
            return Err(invalid("expected a MiddleOut stereo archive"));
        }
        let group = le32(&buf[20..]) as usize;
        let spec = VideoSpec {
            width: le32(&buf[8..]) as usize,
            height: le32(&buf[12..]) as usize,
            fps: le32(&buf[16..]),
            frames: usize::try_from(u64::from_le_bytes(buf[24..32].try_into().unwrap()))
                .map_err(|_| invalid("too many frames"))?,
        }
        .check()?;
        if !matches!(group, 1 | GROUP) {
            return Err(invalid("invalid video group length"));
        }
        let start = prefix_size(spec.frames);
        buf.resize(start, 0);
        file.read_exact(&mut buf[32..])?;
        if crc32fast::hash(&buf[..start - 4]) != le32(&buf[start - 4..]) {
            return Err(invalid("video header or index checksum mismatch"));
        }
        let offsets: Vec<u64> = buf[32..start - 4]
            .chunks_exact(8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let max = (spec.pair_size() + 2 * VIEW_HEADER) as u64;
        if offsets[0] != start as u64
            || offsets[spec.frames] != file.seek(SeekFrom::End(0))?
            || offsets
                .windows(2)
                .any(|w| !(20..=max).contains(&w[1].saturating_sub(w[0])))
        {
            return Err(invalid("invalid frame offsets or file length"));
        }
        Ok(Self {
            spec,
            file,
            offsets,
            legacy,
            group,
            cached: None,
            bytes_read: start as u64,
            pair: Vec::new(),
        })
    }

    pub fn frame(&mut self, index: usize) -> io::Result<&[u8]> {
        if index >= self.spec.frames {
            return Err(invalid("frame out of range"));
        }
        let key = index / self.group * self.group;
        let first = self
            .cached
            .filter(|&n| n >= key && n <= index)
            .map_or(key, |n| n + 1);
        for i in first..=index {
            let start = self.offsets[i];
            self.file.seek(SeekFrom::Start(start))?;
            let mut bytes = vec![0; (self.offsets[i + 1] - start) as usize];
            self.file.read_exact(&mut bytes)?;
            self.bytes_read = self.bytes_read.saturating_add(bytes.len() as u64);
            let previous = (i != key).then_some(&self.pair[..]);
            self.pair = decode_pair(&bytes, self.spec, i, previous, self.legacy)?;
            self.cached = Some(i);
        }
        Ok(&self.pair)
    }

    pub fn restore(mut self, out: &mut impl Write) -> io::Result<()> {
        for i in 0..self.spec.frames {
            out.write_all(self.frame(i)?)?;
        }
        Ok(())
    }
}

fn decode_pair(
    mut bytes: &[u8],
    spec: VideoSpec,
    index: usize,
    prev: Option<&[u8]>,
    legacy: bool,
) -> io::Result<Vec<u8>> {
    let n = spec.pair_size() / 2;
    let mut pair = Vec::with_capacity(n * 2);
    for eye in 0..2 {
        let mut header = [0; VIEW_HEADER];
        bytes.read_exact(&mut header)?;
        let mode = header[0];
        let size = le32(&header[1..]) as usize;
        if (legacy && mode > 11)
            || mode > 12
            || size == 0
            || size > n
            || size > bytes.len()
            || (mode == 0 && size != n)
        {
            return Err(invalid("invalid view mode or size"));
        }
        let (payload, rest) = bytes.split_at(size);
        bytes = rest;
        let raw = match mode {
            0 => payload.to_vec(),
            1 | 2 => codec::decode(payload, n, mode == 2, false)?,
            _ => {
                let kind = mode / 3;
                let reference = match kind {
                    1 | 4 => None,
                    2 => Some(
                        &prev.ok_or_else(|| invalid("temporal reference outside group"))?
                            [eye * n..(eye + 1) * n],
                    ),
                    3 if eye == 1 => Some(&pair[..]),
                    _ => return Err(invalid("invalid video reference")),
                };
                let len = predict::predicted_len(spec.width, spec.height, kind)
                    .ok_or_else(|| invalid("invalid residual length"))?;
                let residuals = match mode {
                    5 | 8 | 11 | 12 => {
                        ans::decode(payload, len, spec.width, spec.height, mode == 12)?
                    }
                    k => codec::decode(payload, len, k % 3 == 1, false)?,
                };
                predict::inverse(&residuals, spec.width, spec.height, kind, reference)?
            }
        };
        if crc((2 * index + eye) as u64, mode, payload, &raw) != le32(&header[5..]) {
            return Err(invalid("video checksum mismatch"));
        }
        pair.extend(raw);
    }
    if !bytes.is_empty() {
        return Err(invalid("trailing bytes in frame"));
    }
    Ok(pair)
}

struct Candidate {
    mode: u8,
    bytes: Vec<u8>,
}

impl Candidate {
    fn consider(&mut self, mode: u8, bytes: Vec<u8>) {
        if bytes.len() < self.bytes.len() {
            *self = Self { mode, bytes };
        }
    }
}

const COSTS: [&str; 12] = [
    "raw",
    "generic",
    "spatial-mo",
    "spatial-ans",
    "spatial-best",
    "temporal-mo",
    "temporal-ans",
    "spatial+temporal",
    "cross-mo",
    "cross-ans",
    "spatial+cross",
    "rgb-ans",
];

#[derive(Default)]
struct Encoded {
    data: Vec<u8>,
    modes: [u8; 2],
    costs: [usize; COSTS.len()],
}

fn encode_pair(
    spec: VideoSpec,
    index: usize,
    pair: &[u8],
    prev: Option<&[u8]>,
    options: Options,
) -> Encoded {
    let mut out = Encoded::default();
    let n = pair.len() / 2;
    for (eye, raw) in pair.chunks_exact(n).enumerate() {
        let mut best = Candidate {
            mode: 0,
            bytes: raw.to_vec(),
        };
        if !options.fast {
            let (mtf, generic) = codec::encode(raw);
            best.consider(1 + u8::from(mtf), generic);
        }
        let mut costs = [0; COSTS.len()];
        costs[0] = n;
        costs[1] = best.bytes.len();
        for kind in 1..=3u8 {
            let base = 2 + (kind as usize - 1) * 3;
            let reference = match kind {
                1 => None,
                2 if options.temporal && prev.is_some() => prev.map(|p| &p[eye * n..(eye + 1) * n]),
                3 if options.cross && eye == 1 => Some(&pair[..n]),
                _ => {
                    let fallback = costs[4];
                    costs[base..base + 3].fill(fallback);
                    continue;
                }
            };
            let residual = predict::forward(raw, spec.width, kind, reference);
            if options.fast {
                best.consider(
                    3 * kind + 2,
                    ans::encode(&residual, spec.width, spec.height, false),
                );
                continue;
            }
            let (mtf, mo) = codec::encode(&residual);
            let ans = ans::encode(&residual, spec.width, spec.height, false);
            costs[base] = mo.len();
            costs[base + 1] = ans.len();
            costs[base + 2] =
                mo.len()
                    .min(ans.len())
                    .min(if kind == 1 { costs[1] } else { costs[4] });
            best.consider(3 * kind + u8::from(mtf), mo);
            best.consider(3 * kind + 2, ans);
        }
        let rgb = predict::forward(raw, spec.width, 4, None);
        let encoded = ans::encode(&rgb, spec.width, spec.height, true);
        costs[11] = encoded.len();
        best.consider(12, encoded);
        for (sum, cost) in out.costs.iter_mut().zip(costs) {
            *sum += VIEW_HEADER + cost;
        }
        out.modes[eye] = best.mode;
        out.data.push(best.mode);
        out.data.extend((best.bytes.len() as u32).to_le_bytes());
        out.data
            .extend(crc((2 * index + eye) as u64, best.mode, &best.bytes, raw).to_le_bytes());
        out.data.extend(best.bytes);
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
pub fn pack_stereo(
    source: &Path,
    dest: &Path,
    geometry: (usize, usize, u32),
    options: Options,
) -> io::Result<Sizes> {
    let (original, archive) = publish(source, dest, |mut file, out| {
        encode(&mut file, out, geometry, options)
    })?;
    Ok(Sizes { original, archive })
}

pub(crate) fn encode(
    file: &mut (impl Read + Seek),
    out: &mut (impl Write + Seek),
    geometry: (usize, usize, u32),
    options: Options,
) -> io::Result<()> {
    let spec = VideoSpec::from_raw(file, geometry)?;
    let group = if options.temporal { GROUP } else { 1 };
    let mut header = spec.header(group);
    let mut offset = prefix_size(spec.frames) as u64;
    out.seek(SeekFrom::Start(offset))?;
    let mut modes = [0usize; 13];
    let stride = spec.pair_size();
    #[cfg(not(target_arch = "wasm32"))]
    let workers = std::thread::available_parallelism()?
        .get()
        .min(8)
        .min((24 * 1024 * 1024 / stride).max(1));
    #[cfg(target_arch = "wasm32")]
    let workers = 1;
    let mut prior = Vec::new();
    for first in (0..spec.frames).step_by(workers) {
        let count = workers.min(spec.frames - first);
        let mut batch = vec![0; stride * count];
        file.read_exact(&mut batch)?;
        #[cfg(target_arch = "wasm32")]
        let results = [encode_pair(
            spec,
            first,
            &batch,
            (!first.is_multiple_of(group)).then_some(prior.as_slice()),
            options,
        )];
        #[cfg(not(target_arch = "wasm32"))]
        let results = std::thread::scope(|s| {
            let mut jobs = vec![];
            for (j, pair) in batch.chunks_exact(stride).enumerate() {
                let index = first + j;
                let prev = if index.is_multiple_of(group) {
                    None
                } else if j == 0 {
                    Some(&prior[..])
                } else {
                    Some(&batch[(j - 1) * stride..j * stride])
                };
                jobs.push(s.spawn(move || encode_pair(spec, index, pair, prev, options)));
            }
            jobs.into_iter()
                .map(|job| {
                    job.join()
                        .map_err(|_| io::Error::other("video encoder worker failed"))
                })
                .collect::<io::Result<Vec<_>>>()
        })?;
        for result in results {
            header.extend(offset.to_le_bytes());
            out.write_all(&result.data)?;
            offset += result.data.len() as u64;
            for mode in result.modes {
                modes[mode as usize] += 1;
            }
        }
        if options.temporal {
            prior = batch[batch.len() - stride..].to_vec();
        }
        if first / 100 != (first + count) / 100 || first + count == spec.frames {
            eprintln!("{}/{} pairs, {} bytes", first + count, spec.frames, offset);
        }
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid("source grew during packing"));
    }
    header.extend(offset.to_le_bytes());
    header.extend(crc32fast::hash(&header).to_le_bytes());
    out.rewind()?;
    out.write_all(&header)?;
    eprintln!("View counts by mode 0–12 {modes:?}");
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn trial(source: &Path, geometry: (usize, usize, u32)) -> io::Result<()> {
    let mut file = File::open(source)?;
    let spec = VideoSpec::from_raw(&mut file, geometry)?;
    if spec.frames < GROUP * 3 {
        return Err(invalid("trial needs at least 12 pairs"));
    }
    let starts = [0, (spec.frames - GROUP) / 2, spec.frames - GROUP];
    let mut costs = [prefix_size(3 * GROUP); COSTS.len()];
    let mut total = prefix_size(3 * GROUP);
    let mut modes = [0; 13];
    let options = Options {
        temporal: true,
        cross: true,
        fast: false,
    };
    let stride = spec.pair_size();
    for first in starts {
        file.seek(SeekFrom::Start(first as u64 * stride as u64))?;
        let mut prev = None;
        for i in first..first + GROUP {
            let mut raw = vec![0; stride];
            file.read_exact(&mut raw)?;
            let entry = encode_pair(spec, i, &raw, prev.as_deref(), options);
            if decode_pair(&entry.data, spec, i, prev.as_deref(), false)? != raw {
                return Err(invalid("trial did not round trip"));
            }
            for (sum, value) in costs.iter_mut().zip(entry.costs) {
                *sum += value;
            }
            for mode in entry.modes {
                modes[mode as usize] += 1;
            }
            total += entry.data.len();
            println!(
                "pair {i} modes {:?}, bytes {}",
                entry.modes,
                entry.data.len()
            );
            prev = Some(raw);
        }
    }
    println!("Window starts {starts:?}, {GROUP} pairs each");
    for (name, cost) in COSTS.iter().zip(costs) {
        println!("{name} {cost}");
    }
    println!("all {total} modes {modes:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn sample() -> (Vec<u8>, Vec<u8>) {
        let dir = tempdir().unwrap();
        let src = dir.path().join("in");
        let dst = dir.path().join("out");
        let mut state = 235u32;
        let mut raw = Vec::new();
        for _ in 0..12 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut data = (0..48 * 32 * 3)
                .map(|i| {
                    let n = (i + state as usize) % 193;
                    (n * n) as u8
                })
                .collect::<Vec<_>>();
            raw.extend(&data);
            data[14] ^= 128;
            raw.extend(&data);
        }
        fs::write(&src, &raw).unwrap();
        pack_stereo(
            &src,
            &dst,
            (48, 32, 10),
            Options {
                temporal: true,
                cross: true,
                fast: false,
            },
        )
        .unwrap();
        (raw, fs::read(dst).unwrap())
    }

    #[test]
    fn seeks_only_fetch_the_requested_group() {
        let (raw, archive) = sample();
        let dir = tempdir().unwrap();
        let path = dir.path().join("video");
        fs::write(&path, archive).unwrap();
        let mut player = Video::open(File::open(&path).unwrap()).unwrap();
        let n = player.spec.pair_size();
        assert_eq!(player.bytes_read, player.offsets[0]);
        assert_eq!(player.frame(0).unwrap(), &raw[..n]);
        assert_eq!(player.bytes_read, player.offsets[1]);
        for i in [11, 4, 5, 0, 2, 8, 10, 3] {
            let before = player.bytes_read;
            assert_eq!(player.frame(i).unwrap(), &raw[i * n..(i + 1) * n]);
            assert!(
                player.bytes_read - before
                    <= player.offsets[i + 1] - player.offsets[i / GROUP * GROUP]
            );
        }
        assert!(player.frame(12).is_err());
        let mut restored = vec![];
        player.restore(&mut restored).unwrap();
        assert_eq!(restored, raw);
    }

    #[test]
    fn rejects_malformed_index_trailing_data_and_corrupt_groups() {
        let (_, archive) = sample();
        let dir = tempdir().unwrap();
        let path = dir.path().join("bad.mo");
        let dest = dir.path().join("no-output");
        for pos in [
            5,
            8,
            16,
            24,
            32,
            59,
            prefix_size(12) - 1,
            prefix_size(12),
            archive.len() - 1,
        ] {
            let mut bad = archive.clone();
            bad[pos] ^= 0x40;
            fs::write(&path, bad).unwrap();
            assert!(crate::unpack(&path, &dest).is_err());
            assert!(!dest.exists());
        }
        let mut bad = archive.clone();
        bad[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        let pos = prefix_size(12) - 4;
        let sum = crc32fast::hash(&bad[..pos]);
        bad[pos..pos + 4].copy_from_slice(&sum.to_le_bytes());
        fs::write(&path, bad).unwrap();
        assert!(Video::open(File::open(&path).unwrap()).is_err());
        for n in [archive.len() - 1, archive.len() + 1] {
            let mut bad = archive.clone();
            bad.resize(n, 0);
            fs::write(&path, bad).unwrap();
            assert!(crate::unpack(&path, &dest).is_err());
        }
    }

    #[test]
    fn late_seek_ignores_an_unrelated_damaged_group() {
        let (raw, mut archive) = sample();
        archive[prefix_size(12) + 5] ^= 1;
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&archive).unwrap();
        file.rewind().unwrap();
        let mut player = Video::open(file).unwrap();
        let stride = player.spec.pair_size();
        assert_eq!(player.frame(11).unwrap(), &raw[11 * stride..]);
        assert!(player.frame(0).is_err());
    }

    #[test]
    fn raw_geometry_is_checked_before_encoding() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("partial");
        let dest = dir.path().join("no-output");
        fs::write(&path, [0; 35]).unwrap();
        for dim in [
            (1, 1, 10),
            (0, 1, 10),
            (usize::MAX, 8, 9),
            (8, 1, 0),
            (9000, 9000, 10),
        ] {
            assert!(pack_stereo(&path, &dest, dim, Options::default()).is_err());
            assert!(!dest.exists());
        }
    }
}
