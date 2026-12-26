use crate::{codec, invalid, wave, Pcm};
use crc32fast::Hasher;
use std::io::{self, Read, Seek, SeekFrom, Write};

const V1_MAX_BLOCK: u64 = (1 << 24) - 1;
const MAX_BLOCK: usize = 1024 * 1024;
const AUDIO_BLOCK: usize = 256 * 1024;

fn var_size(value: usize) -> usize {
    (usize::BITS - value.leading_zeros()).max(1).div_ceil(7) as usize
}

fn put_var(out: &mut impl Write, mut value: u64) -> io::Result<()> {
    while value >= 128 {
        out.write_all(&[value as u8 | 128])?;
        value >>= 7;
    }
    out.write_all(&[value as u8])
}

fn bytes<const N: usize>(src: &mut impl Read) -> io::Result<[u8; N]> {
    let mut data = [0; N];
    src.read_exact(&mut data)?;
    Ok(data)
}

fn var(src: &mut impl Read) -> io::Result<u64> {
    let mut result = 0;
    for shift in (0..64).step_by(7) {
        let [byte] = bytes(src)?;
        if shift == 63 && byte > 1 || shift > 0 && byte == 0 {
            return Err(invalid("overflow or redundant varint group"));
        }
        result |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(result);
        }
    }
    Err(invalid("invalid length"))
}

fn eof(src: &mut impl Read) -> io::Result<()> {
    if src.read(&mut [0])? == 0 {
        Ok(())
    } else {
        Err(invalid("unexpected trailing bytes"))
    }
}

fn checksum(total: u64, offset: u64, mode: u8, payload: &[u8], original: &[u8]) -> u32 {
    let mut crc = Hasher::new();
    crc.update(&total.to_le_bytes());
    crc.update(&offset.to_le_bytes());
    crc.update(&[mode]);
    if mode != 0 {
        crc.update(payload);
    }
    crc.update(original);
    crc.finalize()
}

fn write_block(
    out: &mut impl Write,
    original: &[u8],
    pcm: Option<Pcm>,
    total: u64,
    offset: u64,
) -> io::Result<()> {
    let (mtf, mut coded) = codec::encode(original);
    let mut mode = 1 + u8::from(mtf);
    if let Some(format) = pcm {
        let channels = format.channels as u8;
        let width = (format.bits / 8) as u8;
        for zigzag in [false, true] {
            let planes = wave::filter(original, channels as usize, width as usize, zigzag);
            let (mtf, candidate) = codec::encode(&planes);
            if candidate.len() < coded.len() {
                mode =
                    3 + 8 * u8::from(zigzag) + 4 * (width - 2) + 2 * (channels - 1) + u8::from(mtf);
                coded = candidate;
            }
        }
    }
    let payload = if coded.len() + var_size(coded.len()) < original.len() {
        &coded[..]
    } else {
        mode = 0;
        original
    };
    out.write_all(&[mode])?;
    put_var(out, original.len() as u64)?;
    if mode != 0 {
        put_var(out, payload.len() as u64)?;
    }
    out.write_all(payload)?;
    out.write_all(&checksum(total, offset, mode, payload, original).to_le_bytes())
}

pub(crate) fn pack(
    src: &mut (impl Read + Seek),
    out: &mut impl Write,
    generic: bool,
) -> io::Result<()> {
    let total = src.seek(SeekFrom::End(0))?;
    src.rewind()?;
    let wave = wave::locate(src, total, |file, skip| {
        file.seek(SeekFrom::Current(skip as i64)).map(|_| ())
    })?;
    src.rewind()?;
    out.write_all(b"MOUT\x02")?;
    put_var(out, total)?;
    if total == 0 {
        out.write_all(&[0; 4])?;
    }
    let mut pos = 0;
    let mut buf = vec![0; total.min(MAX_BLOCK as u64) as usize];
    while pos < total {
        let (end, limit, pcm) = match wave {
            Some(w) if pos < w.start => (w.start, MAX_BLOCK, None),
            Some(w) if pos < w.start + w.len => {
                let frame = w.format.frame_bytes();
                (w.start + w.len, AUDIO_BLOCK / frame * frame, Some(w.format))
            }
            _ => (total, MAX_BLOCK, None),
        };
        let count = (end - pos).min(limit as u64) as usize;
        let block = &mut buf[..count];
        src.read_exact(block)?;
        write_block(out, block, pcm.filter(|_| !generic), total, pos)?;
        pos += count as u64;
    }
    eof(src)
}

pub(crate) struct Decoder<R> {
    src: R,
    pub total: u64,
    offset: u64,
    v1: bool,
    legacy_crc: Hasher,
    block: Vec<u8>,
    cursor: usize,
}

struct BlockHeader {
    mode: u8,
    n: u64,
    size: u64,
}

impl<R: Read> Decoder<R> {
    pub fn new(mut src: R) -> io::Result<Self> {
        if bytes::<4>(&mut src)? != *b"MOUT" {
            return Err(invalid("missing MOUT signature"));
        }
        let v1 = match bytes(&mut src)? {
            [1] => true,
            [2] => false,
            _ => return Err(invalid("unsupported MiddleOut version")),
        };
        let total = var(&mut src)?;
        if v1 && total > (1 << 53) - 1 {
            return Err(invalid("v1 length exceeds safe integer range"));
        }
        if total == 0 {
            if bytes::<4>(&mut src)? != [0; 4] {
                return Err(invalid("invalid empty checksum"));
            }
            eof(&mut src)?;
        }
        Ok(Self {
            src,
            total,
            offset: 0,
            v1,
            legacy_crc: Hasher::new(),
            block: Vec::new(),
            cursor: 0,
        })
    }

    fn block_header(&mut self) -> io::Result<BlockHeader> {
        let src = &mut self.src;
        let [mode] = bytes(src)?;
        let n = var(src)?;
        let max = if self.v1 {
            V1_MAX_BLOCK
        } else {
            MAX_BLOCK as u64
        };
        let last_mode = if self.v1 { 2 } else { 18 };
        if mode > last_mode || n == 0 || n > max || n > self.total - self.offset {
            return Err(invalid("invalid block mode or length"));
        }
        let size = if mode == 0 { n } else { var(src)? };
        if size == 0 || size > max {
            return Err(invalid("invalid payload size"));
        }
        Ok(BlockHeader { mode, n, size })
    }

    fn decode_block(&mut self, BlockHeader { mode, n, size }: BlockHeader) -> io::Result<()> {
        let src = &mut self.src;
        let mut payload = vec![0; size as usize];
        src.read_exact(&mut payload)?;
        let block = if mode == 0 {
            std::mem::take(&mut payload)
        } else {
            let decoded = codec::decode(&payload, n as usize, mode.is_multiple_of(2), self.v1)?;
            if mode < 3 {
                decoded
            } else {
                let channels = 1 + ((mode - 3) / 2 % 2) as usize;
                let width = 2 + ((mode - 3) / 4 % 2) as usize;
                if !decoded.len().is_multiple_of(channels * width) {
                    return Err(invalid("incomplete PCM frame"));
                }
                wave::unfilter(&decoded, channels, width, mode >= 11)
            }
        };
        let last = self.offset + n == self.total;
        if self.v1 {
            self.legacy_crc.update(&block);
        }
        if !self.v1 || last {
            let expected = u32::from_le_bytes(bytes(src)?);
            let actual = if self.v1 {
                self.legacy_crc.clone().finalize()
            } else {
                checksum(self.total, self.offset, mode, &payload, &block)
            };
            if expected != actual {
                return Err(invalid("checksum mismatch"));
            }
        }
        if last {
            eof(src)?;
        }
        self.offset += n;
        self.block = block;
        self.cursor = 0;
        Ok(())
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.cursor == self.block.len() {
            if self.offset == self.total {
                return Ok(0);
            }
            let header = self.block_header()?;
            self.decode_block(header)?;
        }
        let count = out.len().min(self.block.len() - self.cursor);
        out[..count].copy_from_slice(&self.block[self.cursor..self.cursor + count]);
        self.cursor += count;
        Ok(count)
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) struct RangeDecoder<R: Read + Seek> {
    pub total: u64,
    decoder: Decoder<R>,
    index: Vec<(u64, u64)>,
}

#[cfg(any(test, target_arch = "wasm32"))]
impl<R: Read + Seek> RangeDecoder<R> {
    const INDEX_LIMIT: u64 = 16_384;

    pub(crate) fn new(src: R) -> io::Result<Self> {
        let mut decoder = Decoder::new(src)?;
        let first = decoder.src.stream_position()?;
        Ok(Self {
            total: decoder.total,
            decoder,
            index: vec![(0, first)],
        })
    }

    fn load(&mut self, offset: u64) -> io::Result<()> {
        let d = &mut self.decoder;
        let upper = self.index.partition_point(|&(start, _)| start <= offset);
        let (start, packed) = self.index[upper - 1];
        if d.block.is_empty() || d.offset > offset || d.offset < start {
            d.block.clear();
            d.src.seek(SeekFrom::Start(packed))?;
            d.offset = start;
            d.legacy_crc = Hasher::new();
        }
        let spacing = self.total.div_ceil(Self::INDEX_LIMIT);
        while d.offset <= offset {
            d.block.clear();
            let header = d.block_header()?;
            if !d.v1 && header.n <= offset - d.offset {
                d.src.seek(SeekFrom::Current(header.size as i64 + 4))?;
                d.offset += header.n;
            } else {
                d.decode_block(header)?;
            }
            if !d.v1
                && d.offset < self.total
                && d.offset.saturating_sub(self.index.last().unwrap().0) >= spacing
            {
                self.index.push((d.offset, d.src.stream_position()?));
            }
        }
        Ok(())
    }

    pub(crate) fn read_at(&mut self, mut offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while offset < self.total && filled < dst.len() {
            let d = &self.decoder;
            if offset >= d.offset || offset < d.offset - d.block.len() as u64 {
                self.load(offset)?;
            }
            let d = &self.decoder;
            let remaining = (d.offset - offset) as usize;
            let count = remaining.min(dst.len() - filled);
            let start = d.block.len() - remaining;
            dst[filled..filled + count].copy_from_slice(&d.block[start..start + count]);
            offset += count as u64;
            filled += count;
        }
        Ok(filled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[derive(Default)]
    struct Counted {
        file: Cursor<Vec<u8>>,
        bytes: usize,
    }

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.file.read(buf)?;
            self.bytes += n;
            Ok(n)
        }
    }

    impl Seek for Counted {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.file.seek(from)
        }
    }

    #[test]
    fn ranges_are_lazy_cached_and_checked() {
        let pcm = Pcm {
            channels: 1,
            bits: 16,
            rate: 44100,
        };
        let samples: Vec<_> = (0..512i16).flat_map(i16::to_le_bytes).collect();
        let total = 3 + samples.len() as u64 + 3;
        let mut src = Counted::default();
        let data = src.file.get_mut();
        data.extend(b"MOUT\x02");
        put_var(data, total).unwrap();
        let first = data.len();
        write_block(data, b"abc", None, total, 0).unwrap();
        let middle = data.len();
        write_block(data, &samples, Some(pcm), total, 3).unwrap();
        let last = data.len();
        write_block(data, b"xyz", None, total, total - 3).unwrap();

        let mut reader = RangeDecoder::new(src).unwrap();
        assert_eq!(reader.decoder.src.bytes, first);
        let mut out = [0; 5];
        reader.read_at(1, &mut out[..2]).unwrap();
        reader.read_at(0, &mut out[..3]).unwrap();
        assert_eq!(&out[..3], b"abc");
        assert_eq!(reader.decoder.src.bytes, middle);
        assert_eq!(reader.read_at(total - 3, &mut out).unwrap(), 3);
        assert_eq!(&out[..3], b"xyz");
        assert!(reader.decoder.src.bytes < last);
        assert_eq!(reader.read_at(u64::MAX, &mut out).unwrap(), 0);
        assert_eq!(reader.read_at(total - 5, &mut out).unwrap(), 5);
        assert_eq!(&out[..2], &samples[samples.len() - 2..]);
        assert_eq!(&out[2..], b"xyz");

        reader.decoder.src.file.get_mut()[last - 1] ^= 1;
        assert!(reader.read_at(3, &mut out).is_err());
        reader.read_at(total - 3, &mut out).unwrap();
        assert_eq!(&out[..3], b"xyz");
    }

    #[test]
    fn backward_v1_ranges_restart_the_whole_file_crc() {
        let mut data = b"MOUT\x01\x06\x00\x03abc\x00\x03def".to_vec();
        data.extend(crc32fast::hash(b"abcdef").to_le_bytes());
        let mut reader = RangeDecoder::new(Cursor::new(&data)).unwrap();
        let mut out = [0; 4];
        assert_eq!(reader.read_at(4, &mut out).unwrap(), 2);
        assert_eq!(&out[..2], b"ef");
        assert_eq!(reader.read_at(1, &mut out).unwrap(), 4);
        assert_eq!(&out, b"bcde");
        data[8] ^= 1;
        let mut bad = RangeDecoder::new(Cursor::new(data)).unwrap();
        assert!(bad.read_at(4, &mut out).is_err());
    }

    #[test]
    fn tiny_v2_blocks_cannot_grow_the_index_without_bound() {
        let limit = RangeDecoder::<Cursor<Vec<u8>>>::INDEX_LIMIT;
        let total = limit * 2;
        let mut data = b"MOUT\x02".to_vec();
        put_var(&mut data, total).unwrap();
        for offset in 0..total {
            let byte = offset as u8;
            data.extend([0, 1, byte]);
            data.extend(checksum(total, offset, 0, &[], &[byte]).to_le_bytes());
        }
        let mut reader = RangeDecoder::new(Cursor::new(data)).unwrap();
        let mut out = [0];
        for offset in [total - 1, total / 2, 2, 31] {
            assert_eq!(reader.read_at(offset, &mut out).unwrap(), 1);
            assert_eq!(out, [offset as u8]);
        }
        assert!(reader.index.len() <= limit as usize);
    }

    #[test]
    fn damaged_coded_block_is_rejected() {
        let source = b"abra cadabra, abra cadabra! ".repeat(9);
        let mut archive = vec![];
        pack(&mut Cursor::new(&source), &mut archive, false).unwrap();
        assert!(archive.len() < source.len());
        let decode = |bytes: &[u8]| {
            let mut restored = vec![];
            Decoder::new(bytes)?.read_to_end(&mut restored)?;
            Ok::<_, io::Error>(restored)
        };
        assert_eq!(decode(&archive).unwrap(), source);
        for end in 0..archive.len() {
            assert!(decode(&archive[..end]).is_err(), "truncated at {end}");
            for bit in 0..8 {
                archive[end] ^= 1 << bit;
                assert!(decode(&archive).is_err(), "byte {end} bit {bit}");
                archive[end] ^= 1 << bit;
            }
        }
    }

    #[test]
    fn shortest_serialized_representation_wins() {
        for channels in [1u16, 2] {
            for bits in [16, 24] {
                let pcm = Pcm {
                    bits,
                    channels,
                    rate: 44100,
                };
                let width = bits as usize / 8;
                let mut data = vec![0u8; pcm.frame_bytes() * 2048];
                let mut state = 65537u32;
                for frame in data.chunks_exact_mut(pcm.frame_bytes()) {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    for (i, sample) in frame.chunks_exact_mut(width).enumerate() {
                        sample.copy_from_slice(&((state >> 9) + i as u32).to_le_bytes()[..width]);
                    }
                }
                let mut best = data.len();
                let mut measure = |input: &[u8]| {
                    let len = codec::encode(input).1.len();
                    best = best.min(len + var_size(len));
                };
                measure(&data);
                for zigzag in [false, true] {
                    let planes = wave::filter(&data, channels as usize, width, zigzag);
                    assert_eq!(
                        wave::unfilter(&planes, channels as usize, width, zigzag),
                        data
                    );
                    measure(&planes);
                }
                let mut block = vec![];
                write_block(&mut block, &data, Some(pcm), data.len() as u64, 0).unwrap();
                assert_eq!(block.len(), 1 + var_size(data.len()) + best + 4);
            }
        }
    }
}
