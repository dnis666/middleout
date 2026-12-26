use crate::{codec, invalid};
use std::io::{self, Read};

const SCALE: u32 = 4096;
const LOW: u32 = 1 << 23;
const MODELS: usize = 24;

#[inline]
fn context(data: &[u8], i: usize, width: usize, plane_size: usize, rgb: bool) -> usize {
    let channel = i / plane_size;
    let p = i % plane_size;
    let left = if !p.is_multiple_of(width) {
        data[i - 1]
    } else {
        0
    };
    let above = if p >= width { data[i - width] } else { 0 };
    let sum = u32::from(left) + u32::from(above);
    let energy = if rgb {
        let west = if p % width >= 2 { data[i - 2] } else { 0 };
        let north = if p >= 2 * width {
            data[i - 2 * width]
        } else {
            0
        };
        (sum + u32::from(west) + u32::from(north)) / 4
    } else {
        sum / 2
    };
    8 * channel + (energy + 1).ilog2().min(7) as usize
}

#[derive(Default, Clone, Copy)]
struct Symbol {
    start: u32,
    freq: u32,
}

fn frequencies(counts: &[u32; 256]) -> [u32; 256] {
    let total = counts.iter().sum::<u32>();
    let mut f = [0; 256];
    if total == 0 {
        f[0] = SCALE;
        return f;
    }
    let free = SCALE - counts.iter().filter(|&&v| v != 0).count() as u32;
    let mut carry = 0u64;
    for (dst, &n) in f.iter_mut().zip(counts) {
        if n != 0 {
            carry += u64::from(n) * u64::from(free);
            *dst = 1 + (carry / u64::from(total)) as u32;
            carry %= u64::from(total);
        }
    }
    f
}

pub(crate) fn encode(input: &[u8], width: usize, height: usize, rgb: bool) -> Vec<u8> {
    let plane_size = width * height;
    let (map, data) = input.split_at(input.len() - 3 * plane_size);
    let mut counts = [[0; 256]; MODELS];
    let mut classes = Vec::with_capacity(data.len());
    for (i, &v) in data.iter().enumerate() {
        let class = context(data, i, width, plane_size, rgb);
        counts[class][v as usize] += 1;
        classes.push(class as u8);
    }
    let mut out = map.to_vec();
    let mut tables = vec![[Symbol::default(); 256]; MODELS];
    for (table, counts) in tables.iter_mut().zip(&counts) {
        let mut start = 0;
        let mut skipped = 0u8;
        for (symbol, freq) in table.iter_mut().zip(frequencies(counts)) {
            if freq == 0 {
                skipped += 1;
                continue;
            }
            if skipped != 0 {
                out.extend([0, skipped]);
                skipped = 0;
            }
            if freq < 255 {
                out.push(freq as u8);
            } else {
                out.push(255);
                out.extend((freq as u16).to_le_bytes());
            }
            *symbol = Symbol { start, freq };
            start += freq;
        }
    }
    let (mtf, packed) = codec::encode(&out);
    if packed.len() + 8 < out.len() {
        let length = out.len() as u32;
        out.clear();
        out.push(1 + u8::from(mtf));
        out.extend(length.to_le_bytes());
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend(packed);
    } else {
        out.insert(0, 0);
    }
    let begin = out.len();
    let mut state = LOW;
    for (&v, &class) in data.iter().zip(&classes).rev() {
        let Symbol { start, freq } = tables[class as usize][v as usize];
        while state >= ((LOW / SCALE) << 8) * freq {
            out.push(state as u8);
            state >>= 8;
        }
        state = (state / freq) * SCALE + state % freq + start;
    }
    out.extend(state.to_be_bytes());
    out[begin..].reverse();
    out
}

fn byte(stream: &mut &[u8]) -> io::Result<u8> {
    let (v, rest) = stream
        .split_first()
        .ok_or_else(|| invalid("truncated rANS"))?;
    *stream = rest;
    Ok(*v)
}

pub(crate) fn decode(
    mut stream: &[u8],
    len: usize,
    width: usize,
    height: usize,
    rgb: bool,
) -> io::Result<Vec<u8>> {
    let plane_size = width * height;
    let side = len - 3 * plane_size;
    let mut result = vec![0; len];
    let (map, data) = result.split_at_mut(side);
    let method = byte(&mut stream)?;
    let decoded;
    let mut metadata = match method {
        0 => stream,
        1 | 2 => {
            let mut bytes = [0; 4];
            stream.read_exact(&mut bytes)?;
            let n = u32::from_le_bytes(bytes) as usize;
            stream.read_exact(&mut bytes)?;
            let k = u32::from_le_bytes(bytes) as usize;
            if n <= side || n > side + MODELS * 256 * 3 || k > stream.len() || k >= n {
                return Err(invalid("bad rANS metadata lengths"));
            }
            decoded = codec::decode(&stream[..k], n, method == 2, false)?;
            stream = &stream[k..];
            &decoded[..]
        }
        _ => return Err(invalid("unknown rANS metadata encoding")),
    };
    metadata.read_exact(map)?;
    let mut tables = vec![[Symbol::default(); 256]; MODELS];
    let mut lookup = vec![[0u8; SCALE as usize]; MODELS];
    for (table, slots) in tables.iter_mut().zip(&mut lookup) {
        let (mut start, mut value) = (0, 0usize);
        while start < SCALE {
            let freq = match byte(&mut metadata)? {
                0 => {
                    let n = byte(&mut metadata)?;
                    if n == 0 || value + n as usize >= 256 {
                        return Err(invalid("bad rANS skip"));
                    }
                    value += n as usize;
                    continue;
                }
                255 => u32::from(u16::from_le_bytes([
                    byte(&mut metadata)?,
                    byte(&mut metadata)?,
                ])),
                v => u32::from(v),
            };
            if value >= 256 || freq == 0 || freq > SCALE - start {
                return Err(invalid("bad rANS frequency"));
            }
            table[value] = Symbol { start, freq };
            slots[start as usize..(start + freq) as usize].fill(value as u8);
            start += freq;
            value += 1;
        }
    }
    if method != 0 && !metadata.is_empty() {
        return Err(invalid("trailing rANS metadata"));
    }
    let mut stream = if method == 0 { metadata } else { stream };
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes)?;
    let mut state = u32::from_le_bytes(bytes);
    if !(LOW..LOW * 256).contains(&state) {
        return Err(invalid("bad initial rANS state"));
    }
    for i in 0..data.len() {
        let class = context(data, i, width, plane_size, rgb);
        let slot = state % SCALE;
        let v = lookup[class][slot as usize];
        data[i] = v;
        let Symbol { start, freq } = tables[class][v as usize];
        state = freq * (state / SCALE) + (slot - start);
        while state < LOW {
            state = (state << 8) | u32::from(byte(&mut stream)?);
        }
    }
    if !stream.is_empty() || state != LOW {
        return Err(invalid("bad rANS termination"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rgb_activity_has_no_cross_plane_or_row_history() {
        let input = [255; 60];
        assert_eq!(context(&input, 20, 5, 20, true), 8);
        assert_eq!(context(&input, 25, 5, 20, true), 14);
        assert_eq!(context(&input, 26, 5, 20, true), 15);
        let packed = encode(&input, 5, 4, true);
        assert_eq!(decode(&packed, input.len(), 5, 4, true).unwrap(), input);
    }

    #[test]
    fn maps_activity_classes_and_bad_streams() {
        for value in [0, 255, 129] {
            let mut src = vec![value; 7 + 3 * 101 * 47];
            for (i, b) in src[400..3000].iter_mut().enumerate() {
                *b = (i * (i + 31) / 7) as u8;
            }
            let packed = encode(&src, 101, 47, false);
            assert_eq!(decode(&packed, src.len(), 101, 47, false).unwrap(), src);
            for cut in [0, 8, packed.len() / 2, packed.len() - 1] {
                assert!(decode(&packed[..cut], src.len(), 101, 47, false).is_err());
            }
            assert!(decode(&[0; 50], src.len(), 101, 47, false).is_err());
        }
    }
}
