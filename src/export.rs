mod cavlc;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod io;
mod motion;
mod transform;
use motion::{Vector, ZERO};

use std::io::{Result, Write};
use transform::Block;

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn bit(&mut self, value: bool) {
        if self.used.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if value {
            self.bytes[self.used / 8] |= 128 >> (self.used % 8);
        }
        self.used += 1;
    }

    fn bits(&mut self, value: u32, count: u32) {
        for i in (0..count).rev() {
            self.bit(value & (1 << i) != 0);
        }
    }

    fn ue(&mut self, value: u32) {
        let width = (value + 1).ilog2();
        self.bits(0, width);
        self.bits(value + 1, width + 1);
    }

    fn se(&mut self, value: i32) {
        self.ue(2 * value.unsigned_abs() - u32::from(value > 0));
    }

    fn len(&self) -> usize {
        self.used
    }

    fn append(&mut self, other: &Bits) {
        for i in 0..other.used {
            self.bit(other.bytes[i / 8] & (128 >> (i % 8)) != 0);
        }
    }

    fn clear(&mut self) {
        self.used = 0;
        self.bytes.clear();
    }

    fn nal(&mut self, writer: &mut impl Write, header: u8) -> Result<()> {
        self.bit(true);
        writer.write_all(&[0, 0, 0, 1, header])?;
        let mut start = 0;
        let mut zeros = 0;
        for (i, &b) in self.bytes.iter().enumerate() {
            if zeros == 2 && b <= 3 {
                writer.write_all(&self.bytes[start..i])?;
                writer.write_all(&[3])?;
                start = i;
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        writer.write_all(&self.bytes[start..])?;
        self.clear();
        Ok(())
    }
}

fn headers(writer: &mut impl Write, width: usize, height: usize) -> Result<()> {
    let mut b = Bits::default();
    b.bits(66, 8);
    b.bits(0xc0, 8);
    b.bits(51, 8);
    b.ue(0);
    b.ue(0);
    b.ue(2);
    b.ue(1);
    b.bit(false);
    b.ue((width / 16 - 1) as u32);
    b.ue((height / 16 - 1) as u32);
    b.bit(true);
    b.bit(true);
    b.bit(false);
    b.bit(true);

    b.bit(true);
    b.bits(1, 8);
    b.bit(false);
    b.bit(true);
    b.bits(5, 3);
    b.bit(false);
    b.bit(true);
    b.bits(0x010101, 24);
    b.bit(true);
    b.ue(0);
    b.ue(0);
    b.bit(true);
    b.bits(1, 32);
    b.bits(60, 32);
    b.bit(true);
    b.bits(0, 3);
    b.bit(true);
    b.bit(true);
    for v in [0, 0, 10, 10, 0, 1] {
        b.ue(v);
    }
    b.nal(writer, 0x67)?;

    b.ue(0);
    b.ue(0);
    b.bit(false);
    b.bit(false);
    b.ue(0);
    b.ue(0);
    b.ue(0);
    b.bits(0, 3);
    b.se(-26);
    b.se(0);
    b.se(0);
    b.bit(true);
    b.bit(false);
    b.bit(false);
    b.nal(writer, 0x68)
}

const GOP: usize = 90;

fn slice_header(out: &mut Bits, frame: usize) {
    let intra = frame.is_multiple_of(GOP);
    out.ue(0);
    out.ue(if intra { 2 } else { 0 });
    out.ue(0);
    out.bits((frame % GOP % 16) as u32, 4);
    if intra {
        out.ue((frame / GOP % 2) as u32);
        out.bits(0, 2);
    } else {
        out.bits(0, 3);
    }
    out.se(0);
    out.ue(1);
}

type Macroblock = [u8; 384];
type Counts = [u8; 24];

fn read_mb(frame: &[u8], width: usize, x: usize, y: usize, mb: &mut Macroblock) {
    let pixels = frame.len() * 2 / 3;
    for (base, start, w, stride) in [
        (0, 0, 16, width),
        (pixels, 256, 8, width / 2),
        (pixels + pixels / 4, 320, 8, width / 2),
    ] {
        for row in 0..w {
            let source = base + (y * w + row) * stride + x * w;
            let dest = start + row * w;
            mb[dest..dest + w].copy_from_slice(&frame[source..source + w]);
        }
    }
}

fn intra_dc(frame: &[u8], width: usize, x: usize, y: usize, mb: &mut Macroblock) {
    let pixels = frame.len() * 2 / 3;
    for (base, start, w, stride) in [
        (0, 0, 16, width),
        (pixels, 256, 8, width / 2),
        (pixels + pixels / 4, 320, 8, width / 2),
    ] {
        for row in (0..w).step_by(4) {
            for col in (0..w).step_by(4) {
                let sx = x * w + col;
                let sy = y * w + row;
                let (tx, ty) = if w == 16 { (sx, sy) } else { (x * w, y * w) };
                let top = ty > 0 && !(w == 8 && row > 0 && col == 0 && tx > 0);
                let left = tx > 0 && !(w == 8 && col > 0 && row == 0 && ty > 0);
                let mut sum = 0u32;
                for j in 0..4 {
                    if top {
                        sum += frame[base + (ty - 1) * stride + sx + j] as u32;
                    }
                    if left {
                        sum += frame[base + (sy + j) * stride + tx - 1] as u32;
                    }
                }
                let dc = match (top, left) {
                    (true, true) => (sum + 4) / 8,
                    (false, false) => 128,
                    _ => (sum + 2) / 4,
                };
                for j in 0..4 {
                    let off = start + (row + j) * w + col;
                    mb[off..off + 4].fill(dc as u8);
                }
            }
        }
    }
}

struct Residual {
    coeff: [Block; 24],
    dc: [[i32; 4]; 2],
    cbp: u32,
}

const SCAN: [usize; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];

fn residual(current: &Macroblock, reference: &Macroblock) -> Option<Residual> {
    let mut diff = [[0; 16]; 24];
    for (i, block) in diff.iter_mut().enumerate() {
        let (base, w, k) = if i < 16 { (0, 16, i) } else { (256, 8, i - 16) };
        let pos = base + k / (w / 4) * 4 * w + k % (w / 4) * 4;
        for (j, v) in block.iter_mut().enumerate() {
            let idx = pos + j / 4 * w + j % 4;
            *v = current[idx] as i32 - reference[idx] as i32;
        }
    }
    let mut coeff = [[0; 16]; 24];
    let mut cbp = 0;
    for (n, &i) in SCAN.iter().enumerate() {
        if diff[i] != [0; 16] {
            coeff[i] = transform::luma(&diff[i])?;
            cbp |= 1 << (n / 4);
        }
    }
    let mut dc = [[0; 4]; 2];
    for (i, d) in dc.iter_mut().enumerate() {
        let off = 16 + 4 * i;
        *d = transform::chroma(&diff[off..off + 4], &mut coeff[off..off + 4])?;
    }
    if coeff[16..].iter().any(|&block| block != [0; 16]) {
        cbp |= 32;
    } else if dc != [[0; 4]; 2] {
        cbp |= 16;
    }
    Some(Residual { coeff, dc, cbp })
}

const INTER: [u32; 48] = [
    0, 16, 1, 2, 4, 8, 32, 3, 5, 10, 12, 15, 47, 7, 11, 13, 14, 6, 9, 31, 35, 37, 42, 44, 33, 34,
    36, 40, 39, 43, 45, 46, 17, 18, 20, 24, 19, 21, 26, 28, 23, 27, 29, 30, 22, 25, 38, 41,
];
const INTRA: [u32; 48] = [
    47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21, 26, 28,
    35, 37, 42, 44, 1, 2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41,
];

struct Neighbors<'a> {
    left: Option<&'a Counts>,
    top: Option<&'a Counts>,
}

impl Neighbors<'_> {
    fn nc(&self, counts: &Counts, i: usize) -> i32 {
        let width = if i < 16 { 4 } else { 2 };
        let left = if i.is_multiple_of(width) {
            self.left.map(|c| c[i + width - 1])
        } else {
            Some(counts[i - 1])
        };
        let top = if i % (width * width) < width {
            self.top.map(|c| c[i + width * (width - 1)])
        } else {
            Some(counts[i - width])
        };
        match (left, top) {
            (Some(a), Some(b)) => (i32::from(a) + i32::from(b) + 1) / 2,
            (a, b) => i32::from(a.or(b).unwrap_or(0)),
        }
    }
}

impl Residual {
    fn write(&self, out: &mut Bits, intra: bool, adj: &Neighbors, mvd: Vector) -> Option<Counts> {
        out.ue(0);
        let table = if intra {
            out.bits(0xffff, 16);
            out.ue(0);
            INTRA
        } else {
            out.se(mvd.0);
            out.se(mvd.1);
            INTER
        };
        out.ue(table.iter().position(|&v| v == self.cbp)? as u32);
        let mut counts = [0; 24];
        if self.cbp == 0 {
            return Some(counts);
        }
        out.se(0);
        for (n, &i) in SCAN.iter().enumerate() {
            if self.cbp & (1 << (n / 4)) != 0 {
                let block = &self.coeff[i];
                if !cavlc::residual(out, block, adj.nc(&counts, i)) {
                    return None;
                }
                counts[i] = block.iter().filter(|&&x| x != 0).count() as u8;
            }
        }
        if self.cbp >= 16 {
            for dc in &self.dc {
                if !cavlc::residual(out, dc, -1) {
                    return None;
                }
            }
        }
        if self.cbp >= 32 {
            for i in 16..24 {
                let ac = &self.coeff[i][1..];
                if !cavlc::residual(out, ac, adj.nc(&counts, i)) {
                    return None;
                }
                counts[i] = ac.iter().filter(|&&x| x != 0).count() as u8;
            }
        }
        Some(counts)
    }
}

#[derive(Default)]
struct Stats {
    skipped: usize,
    predicted: usize,
    pcm: usize,
    extra: usize,
    wins: usize,
}

fn encode_picture(
    out: &mut Bits,
    current: &[u8],
    prev: &[u8],
    width: usize,
    frame: usize,
    stats: &mut Stats,
    motion: bool,
) -> Result<()> {
    let intra = frame.is_multiple_of(GOP);
    slice_header(out, frame);
    let columns = width / 16;
    let mut above = vec![[0; 24]; columns];
    let mut skip = 0;
    let mut samples = [0; 384];
    let mut reference = [0; 384];
    let mut vectors = vec![None; current.len() / 384];
    let pixels = current.len() * 2 / 3;
    let extra = if motion && !intra {
        Some(crate::temporal_offsets(
            &current[..pixels],
            &prev[..pixels],
            width,
        )?)
    } else {
        None
    };
    let mut candidate = Bits::default();
    let mut best = Bits::default();
    for y in 0..current.len() / 384 / columns {
        let mut left = None;
        for (x, top) in above.iter_mut().enumerate() {
            let index = y * columns + x;
            read_mb(current, width, x, y, &mut samples);
            let view = motion::Reference {
                frame: prev,
                width,
                x,
                y,
            };
            let (pred, implicit) = motion::predictors(&vectors, columns, index);
            let mut choices = [ZERO; 4];
            if intra {
                intra_dc(current, width, x, y, &mut reference);
            } else {
                if view.predict(implicit, &mut reference) && samples == reference {
                    stats.skipped += 1;
                    skip += 1;
                    vectors[index] = Some(implicit);
                    *top = [0; 24];
                    left = Some(*top);
                    continue;
                }
                out.ue(skip);
                skip = 0;
                choices[1] = pred;
                choices[2] = view.diamond(&samples, pred);
                if let Some(offsets) = &extra {
                    choices[3] = offsets[index];
                }
            }
            let adjacent = Neighbors {
                left: left.as_ref(),
                top: (y > 0).then_some(&*top),
            };
            let mut limit = (out.len() + 9).next_multiple_of(8) - out.len() + 384 * 8;
            let mut winner = None;
            for (k, &mv) in choices.iter().enumerate() {
                if choices[..k].contains(&mv) {
                    continue;
                }
                if !intra && !view.predict(mv, &mut reference) {
                    continue;
                }
                if k == 3 {
                    stats.extra += 1;
                }
                let Some(r) = residual(&samples, &reference) else {
                    continue;
                };
                candidate.clear();
                let mvd = (4 * (mv.0 - pred.0), 4 * (mv.1 - pred.1));
                let Some(counts) = r.write(&mut candidate, intra, &adjacent, mvd) else {
                    continue;
                };
                if candidate.len() < limit {
                    limit = candidate.len();
                    winner = Some((k, counts));
                    std::mem::swap(&mut best, &mut candidate);
                }
            }
            *top = if let Some((k, counts)) = winner {
                stats.predicted += 1;
                stats.wins += usize::from(k == 3);
                if !intra {
                    vectors[index] = Some(choices[k]);
                }
                out.append(&best);
                counts
            } else {
                stats.pcm += 1;
                out.ue(if intra { 25 } else { 30 });
                out.used = out.used.next_multiple_of(8);
                out.bytes.extend_from_slice(&samples);
                out.used += samples.len() * 8;
                [16; 24]
            };
            left = Some(*top);
        }
    }
    if skip > 0 {
        out.ue(skip);
    }
    Ok(())
}

fn validate_dimensions(width: u64, height: u64) -> Result<()> {
    if !(16..=1280).contains(&width)
        || !(16..=720).contains(&height)
        || !width.is_multiple_of(16)
        || !height.is_multiple_of(16)
    {
        return Err(crate::invalid(
            "expected dimensions divisible by 16 up to 1280x720",
        ));
    }
    Ok(())
}

pub(super) struct Encoder {
    width: usize,
    height: usize,
    frames: usize,
    frame: usize,
    motion: bool,
    pub(super) current: Vec<u8>,
    prev: Vec<u8>,
    bits: Bits,
    stats: Stats,
}

impl Encoder {
    pub(super) fn new(width: usize, height: usize, frames: usize, motion: bool) -> Result<Self> {
        validate_dimensions(width as u64, height as u64)?;
        if frames == 0 || frames.checked_mul(width * height / 256).is_none() {
            return Err(crate::invalid("invalid frame count"));
        }
        let size = width * height * 3 / 2;
        Ok(Self {
            width,
            height,
            frames,
            frame: 0,
            motion,
            current: vec![0; size],
            prev: vec![0; size],
            bits: Bits::default(),
            stats: Stats::default(),
        })
    }

    pub(super) fn encode_avc(&mut self, output: &mut impl Write) -> Result<()> {
        if self.frame == self.frames {
            return Err(crate::invalid("unexpected extra decoded frames"));
        }
        if self.frame == 0 {
            headers(output, self.width, self.height)?;
        }
        encode_picture(
            &mut self.bits,
            &self.current,
            &self.prev,
            self.width,
            self.frame,
            &mut self.stats,
            self.motion,
        )?;
        let nal = if self.frame.is_multiple_of(GOP) {
            0x65
        } else {
            0x41
        };
        self.bits.nal(output, nal)?;
        self.prev.copy_from_slice(&self.current);
        self.frame += 1;
        Ok(())
    }

    pub(super) fn tried(&self) -> usize {
        self.stats.extra
    }

    pub(super) fn selected(&self) -> usize {
        self.stats.wins
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn encode_stream(
    mut input: impl std::io::Read,
    mut output: impl Write,
    width: usize,
    height: usize,
    frames: usize,
    motion: bool,
) -> Result<()> {
    let mut encoder = Encoder::new(width, height, frames, motion)?;
    for _ in 0..frames {
        input.read_exact(&mut encoder.current)?;
        encoder.encode_avc(&mut output)?;
    }
    if input.read(&mut [0u8])? != 0 {
        return Err(crate::invalid("unexpected extra decoded frames"));
    }
    output.flush()?;
    let stats = &encoder.stats;
    eprintln!(
        "H.264 macroblocks: {} skipped, {} predicted, {} PCM",
        stats.skipped, stats.predicted, stats.pcm
    );
    eprintln!(
        "MiddleOut temporal search {}. Additional vectors tried {}, selected {}",
        if motion { "on" } else { "off" },
        encoder.tried(),
        encoder.selected()
    );
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn stuffing_and_padding() {
        let mut b = Bits::default();
        for v in [0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4] {
            b.bits(v, 8);
        }
        let mut out = Vec::new();
        b.nal(&mut out, 0x65).unwrap();
        assert_eq!(
            out,
            [0, 0, 0, 1, 0x65, 0, 0, 3, 1, 0, 0, 3, 2, 0, 0, 3, 3, 0, 0, 4, 128]
        );
        assert_eq!(b.len(), 0);
    }

    #[test]
    fn missing_and_extra_samples_are_errors() {
        for len in [383, 385] {
            assert!(encode_stream(vec![128; len].as_slice(), Vec::new(), 16, 16, 1, true).is_err());
        }
    }

    #[test]
    fn frame_session_matches_native_annex_b() {
        let mut frame = vec![128; 64 * 48 * 3 / 2];
        let mut seed = 19u32;
        for v in &mut frame[..64 * 48] {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *v = seed as u8;
        }
        for (motion, checksum, tried, selected) in
            [(false, 4_260_999_116, 0, 0), (true, 103_271_412, 433, 16)]
        {
            let mut encoder = Encoder::new(64, 48, 95, motion).unwrap();
            let input = encoder.current.as_ptr();
            encoder.current.copy_from_slice(&frame);
            let mut data = Vec::new();
            let mut crc = crc32fast::Hasher::new();
            for i in 0..95 {
                assert_eq!(input, encoder.current.as_ptr());
                encoder.current[..64 * 48].rotate_left(if i % 3 == 0 { 16 } else { 8 });
                data.clear();
                encoder.encode_avc(&mut data).unwrap();
                crc.update(&data);
            }
            assert_eq!(crc.finalize(), checksum);
            assert_eq!((encoder.tried(), encoder.selected()), (tried, selected));
            assert!(encoder.encode_avc(&mut data).is_err());
        }
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn both_modes_decode_exactly_across_keyframes() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = 19u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        let mut frame = vec![128; 64 * 48 * 3 / 2];
        let mut source = Vec::new();
        for i in 0..GOP + 5 {
            if i % 7 == 0 {
                frame.iter_mut().for_each(|v| *v = random());
            } else if i % 5 != 0 {
                frame[..64 * 48].rotate_left(i % 11);
                for _ in 0..20 {
                    let k = (random() as usize) * 17;
                    frame[k] = frame[k].wrapping_add(random() % 11);
                }
            }
            source.extend_from_slice(&frame);
        }
        for mode in [false, true] {
            let mut stream = Vec::new();
            encode_stream(source.as_slice(), &mut stream, 64, 48, GOP + 5, mode).unwrap();
            let path = dir.path().join("test.h264");
            std::fs::write(&path, stream).unwrap();
            let decoded = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin", "-v", "error", "-xerror", "-hwaccel", "none", "-i",
                ])
                .arg(path)
                .args([
                    "-fps_mode",
                    "passthrough",
                    "-pix_fmt",
                    "+yuv420p",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(
                decoded.status.success(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            assert_eq!(decoded.stdout.len(), source.len());
            assert!(decoded.stdout == source);
        }
    }
}
