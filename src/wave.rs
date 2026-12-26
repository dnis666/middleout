use std::io::{self, Read};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pcm {
    pub channels: u16,
    pub bits: u16,
    pub rate: u32,
}

impl Pcm {
    pub(crate) fn frame_bytes(self) -> usize {
        usize::from(self.channels * (self.bits / 8))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Region {
    pub format: Pcm,
    pub start: u64,
    pub len: u64,
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn dword(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn parse_fmt(bytes: &[u8]) -> Option<Pcm> {
    let format = Pcm {
        channels: word(&bytes[2..]),
        bits: word(&bytes[14..]),
        rate: dword(&bytes[4..]),
    };
    if !matches!(format.channels, 1 | 2)
        || !matches!(format.bits, 16 | 24)
        || format.rate == 0
        || word(&bytes[12..]) as usize != format.frame_bytes()
        || format.rate.checked_mul(format.frame_bytes() as u32)? != dword(&bytes[8..])
    {
        return None;
    }
    match (word(bytes), bytes.len()) {
        (1, 16) => Some(format),
        (1, 18) if word(&bytes[16..]) == 0 => Some(format),
        (0xfffe, 40)
            if word(&bytes[16..]) == 22
                && word(&bytes[18..]) == format.bits
                && bytes[24..] == [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113] =>
        {
            Some(format)
        }
        _ => None,
    }
}

pub(crate) fn locate<R: Read>(
    reader: &mut R,
    total: u64,
    mut skip: impl FnMut(&mut R, u64) -> io::Result<()>,
) -> io::Result<Option<Region>> {
    if total < 12 {
        return Ok(None);
    }
    let mut riff = [0; 12];
    reader.read_exact(&mut riff)?;
    let end = 8 + u64::from(dword(&riff[4..]));
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" || end > total {
        return Ok(None);
    }
    let mut format = None;
    let mut start = 12;
    while start + 8 <= end {
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let len = u64::from(dword(&chunk[4..]));
        start += 8;
        let padded = len + len % 2;
        if padded > end - start {
            return Ok(None);
        }
        match &chunk[..4] {
            b"fmt " => {
                if format.is_some() || !matches!(len, 16 | 18 | 40) {
                    return Ok(None);
                }
                let mut buf = [0; 40];
                reader.read_exact(&mut buf[..len as usize])?;
                format = parse_fmt(&buf[..len as usize]);
                if format.is_none() {
                    return Ok(None);
                }
            }
            b"data" => {
                return Ok(format
                    .filter(|pcm| len > 0 && len.is_multiple_of(pcm.frame_bytes() as u64))
                    .map(|format| Region { format, start, len }));
            }
            _ => skip(reader, padded)?,
        }
        start += padded;
    }
    Ok(None)
}

pub(crate) fn signed_sample(bytes: &[u8]) -> i32 {
    if bytes.len() == 2 {
        i16::from_le_bytes([bytes[0], bytes[1]]) as i32
    } else {
        i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8
    }
}

pub(crate) fn filter(src: &[u8], channels: usize, width: usize, zigzag: bool) -> Vec<u8> {
    let frames = src.len() / (channels * width);
    let mut planes = vec![0; src.len()];
    let mut prev = [0; 2];
    for (i, sample) in src.chunks_exact(width).enumerate() {
        let channel = i % channels;
        let current = signed_sample(sample);
        let mut delta = (current - prev[channel]).to_le_bytes();
        if zigzag {
            let d = signed_sample(&delta[..width]);
            delta = ((d << 1) ^ (d >> 31)).to_le_bytes();
        }
        prev[channel] = current;
        for j in 0..width {
            planes[(channel * width + j) * frames + i / channels] = delta[j];
        }
    }
    planes
}

pub(crate) fn unfilter(planes: &[u8], channels: usize, width: usize, zigzag: bool) -> Vec<u8> {
    let frames = planes.len() / (channels * width);
    let mut out = vec![0; planes.len()];
    let mut prev = [0i32; 2];
    for (i, sample) in out.chunks_exact_mut(width).enumerate() {
        let channel = i % channels;
        let mut delta = [0; 4];
        for j in 0..width {
            delta[j] = planes[(channel * width + j) * frames + i / channels];
        }
        let mut d = i32::from_le_bytes(delta);
        if zigzag {
            d = (d >> 1) ^ -(d & 1);
        }
        prev[channel] = prev[channel].wrapping_add(d);
        sample.copy_from_slice(&prev[channel].to_le_bytes()[..width]);
    }
    out
}
