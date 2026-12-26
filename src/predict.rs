use crate::invalid;
use std::io;

const TILE: usize = 16;

pub(crate) fn predicted_len(width: usize, height: usize, kind: u8) -> Option<usize> {
    let entry = match kind {
        1 | 4 => 0,
        2 => 2,
        3 => 1,
        _ => return None,
    };
    let raw = width.checked_mul(height)?.checked_mul(3)?;
    if raw == 0 {
        return None;
    }
    let tiles = width.div_ceil(TILE) * height.div_ceil(TILE);
    raw.checked_add(tiles * entry)
}

fn planes(rgb: &[u8], kind: u8) -> Vec<u8> {
    let n = rgb.len() / 3;
    let mut data = vec![0; rgb.len()];
    for (i, pixel) in rgb.chunks_exact(3).enumerate() {
        if kind == 4 {
            data[i] = pixel[0];
            data[n + i] = pixel[1];
            data[2 * n + i] = pixel[2];
            continue;
        }
        let g = pixel[1];
        data[i] = g;
        data[n + i] = pixel[0].wrapping_sub(g).wrapping_add(128);
        data[2 * n + i] = pixel[2].wrapping_sub(g).wrapping_add(128);
    }
    data
}

#[inline]
fn med(plane: &[u8], i: usize, x: usize, width: usize) -> u8 {
    if x == 0 {
        return if i == 0 { 0 } else { plane[i - width] };
    }
    if i < width {
        return plane[i - 1];
    }
    let a = i16::from(plane[i - 1]);
    let b = i16::from(plane[i - width]);
    let c = i16::from(plane[i - width - 1]);
    (a + b - c).clamp(a.min(b), a.max(b)) as u8
}

#[inline]
fn residual(value: u8, prediction: u8) -> u8 {
    let d = value.wrapping_sub(prediction) as i8;
    ((d << 1) ^ (d >> 7)) as u8
}

#[inline]
fn restore(code: u8, prediction: u8) -> u8 {
    prediction.wrapping_add((code >> 1) ^ 0u8.wrapping_sub(code & 1))
}

#[derive(Clone, Copy)]
struct Tile {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    width: usize,
    height: usize,
}

fn tiles(width: usize, height: usize) -> impl Iterator<Item = Tile> {
    (0..height).step_by(TILE).flat_map(move |y| {
        (0..width).step_by(TILE).map(move |x| Tile {
            x,
            y,
            width,
            height,
            w: TILE.min(width - x),
            h: TILE.min(height - y),
        })
    })
}

impl Tile {
    fn start(self) -> usize {
        self.y * self.width + self.x
    }

    fn shifted(self, (dx, dy): (isize, isize)) -> Option<usize> {
        let x = self.x.checked_add_signed(dx)?;
        let y = self.y.checked_add_signed(dy)?;
        if x > self.width - self.w || y > self.height - self.h {
            return None;
        }
        Some(y * self.width + x)
    }

    fn search(
        self,
        src: &[u8],
        reference: &[u8],
        kind: u8,
        prior: (isize, isize),
    ) -> (isize, isize) {
        let mut best = (u32::MAX, (0, 0));
        let check = |best: &mut (u32, (isize, isize)), shift| {
            let Some(other) = self.shifted(shift) else {
                return;
            };
            let mut score = 0;
            for row in (0..self.h).step_by(4) {
                let offset = row * self.width;
                for x in (0..self.w).step_by(4) {
                    let p = offset + x;
                    score += u32::from(src[self.start() + p].abs_diff(reference[other + p]));
                }
                if score >= best.0 {
                    return;
                }
            }
            *best = (score, shift);
        };
        if kind == 3 {
            let max = (self.width - self.x - self.w).min(126);
            for dx in 0..=max {
                check(&mut best, (dx as isize, 0));
                if best.0 == 0 {
                    break;
                }
            }
        } else {
            check(&mut best, (0, 0));
            check(&mut best, prior);
            for step in [16, 8, 4, 2, 1] {
                if best.0 == 0 {
                    break;
                }
                let (cx, cy) = best.1;
                for dx in [-step, 0, step] {
                    for dy in [-step, 0, step] {
                        let shift = (cx + dx, cy + dy);
                        if (dx != 0 || dy != 0)
                            && (-63..=63).contains(&shift.0)
                            && (-128..=127).contains(&shift.1)
                        {
                            check(&mut best, shift);
                        }
                    }
                }
            }
        }
        best.1
    }
}

pub fn temporal_offsets(
    current: &[u8],
    previous: &[u8],
    width: usize,
) -> io::Result<Vec<(i32, i32)>> {
    if width == 0
        || current.is_empty()
        || current.len() != previous.len()
        || !current.len().is_multiple_of(width)
    {
        return Err(invalid("invalid temporal prediction planes"));
    }
    let mut prior = (0, 0);
    Ok(tiles(width, current.len() / width)
        .map(|tile| {
            prior = tile.search(current, previous, 2, prior);
            (prior.0 as i32, prior.1 as i32)
        })
        .collect())
}

fn cost_change(tile: Tile, other: usize, src: &[u8], reference: &[u8], spatial: &[u8]) -> i32 {
    let bits = |v: u8| (u32::from(v) + 1).ilog2() as i32;
    let mut change = 0;
    for y in 0..tile.h {
        for x in 0..tile.w {
            let p = y * tile.width + x;
            let i = tile.start() + p;
            change += bits(residual(src[i], reference[other + p])) - bits(spatial[i]);
        }
    }
    change
}

pub(crate) fn forward(src: &[u8], width: usize, kind: u8, reference: Option<&[u8]>) -> Vec<u8> {
    let n = src.len() / 3;
    let height = n / width;
    let len = predicted_len(width, height, kind).expect("validated RGB24 view");
    let mut data = vec![0; len];
    let (map, codes) = data.split_at_mut(len - src.len());
    let src = planes(src, kind);
    for (plane, out) in src.chunks_exact(n).zip(codes.chunks_exact_mut(n)) {
        for (i, row) in out.chunks_exact_mut(width).enumerate() {
            for (x, code) in row.iter_mut().enumerate() {
                let p = i * width + x;
                *code = residual(plane[p], med(plane, p, x, width));
            }
        }
    }
    if matches!(kind, 1 | 4) {
        return data;
    }
    let reference = planes(reference.expect("reference required by predictor"), kind);
    let mut prior = (0, 0);
    for (tile, entry) in
        tiles(width, height).zip(map.chunks_exact_mut(if kind == 2 { 2 } else { 1 }))
    {
        prior = tile.search(&src, &reference, kind, prior);
        let other = tile.shifted(prior).unwrap();
        let cost = |base: usize| {
            cost_change(
                tile,
                other,
                &src[base..],
                &reference[base..],
                &codes[base..],
            )
        };
        let green = cost(0);
        let chroma = cost(n) + cost(2 * n);
        if green + chroma.min(0) >= 0 {
            continue;
        }
        let (dx, dy) = prior;
        if kind == 2 {
            entry[0] = (dx + 64) as u8;
            entry[1] = dy as u8;
        } else {
            entry[0] = (dx + 1) as u8;
        }
        if chroma >= 0 {
            entry[0] |= 128;
        }
        for channel in 0..if chroma >= 0 { 1 } else { 3 } {
            for y in 0..tile.h {
                for x in 0..tile.w {
                    let p = channel * n + y * width + x;
                    let i = tile.start() + p;
                    codes[i] = residual(src[i], reference[other + p]);
                }
            }
        }
    }
    data
}

pub(crate) fn inverse(
    data: &[u8],
    width: usize,
    height: usize,
    kind: u8,
    reference: Option<&[u8]>,
) -> io::Result<Vec<u8>> {
    if predicted_len(width, height, kind) != Some(data.len()) {
        return Err(invalid("invalid RGB24 prediction length or kind"));
    }
    let n = width * height;
    let reference = if matches!(kind, 1 | 4) {
        Vec::new()
    } else {
        planes(
            reference
                .filter(|r| r.len() == n * 3)
                .ok_or_else(|| invalid("missing or invalid prediction reference"))?,
            kind,
        )
    };
    let (mut map, codes) = data.split_at(data.len() - 3 * n);
    let mut decoded = vec![0; 3 * n];
    for tile in tiles(width, height) {
        let (other, referenced) = if matches!(kind, 1 | 4) {
            (0, 0)
        } else {
            let (entry, tail) = map.split_at(if kind == 2 { 2 } else { 1 });
            map = tail;
            let code = entry[0] & 127;
            if code == 0 {
                if entry.iter().any(|&b| b != 0) {
                    return Err(invalid("invalid spatial fallback code"));
                }
                (0, 0)
            } else {
                let shift = if kind == 2 {
                    (code as isize - 64, entry[1] as i8 as isize)
                } else {
                    (code as isize - 1, 0)
                };
                let start = tile
                    .shifted(shift)
                    .ok_or_else(|| invalid("prediction outside reference"))?;
                (start, if entry[0] & 128 != 0 { 1 } else { 3 })
            }
        };
        for (channel, plane) in decoded.chunks_exact_mut(n).enumerate() {
            let base = channel * n;
            for y in 0..tile.h {
                for x in 0..tile.w {
                    let offset = y * width + x;
                    let i = tile.start() + offset;
                    let prediction = if channel < referenced {
                        reference[base + other + offset]
                    } else {
                        med(plane, i, tile.x + x, width)
                    };
                    plane[i] = restore(codes[base + i], prediction);
                }
            }
        }
    }
    let mut rgb = Vec::with_capacity(n * 3);
    for i in 0..n {
        if kind == 4 {
            rgb.extend([decoded[i], decoded[n + i], decoded[2 * n + i]]);
            continue;
        }
        let g = decoded[i];
        rgb.extend([
            decoded[n + i].wrapping_add(g).wrapping_sub(128),
            g,
            decoded[n * 2 + i].wrapping_add(g).wrapping_sub(128),
        ]);
    }
    Ok(rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_bytes(len: usize) -> Vec<u8> {
        let mut s = 177u32;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as u8
            })
            .collect()
    }

    #[test]
    fn round_trip_at_tile_edges_and_modular_limits() {
        for (w, h) in [(1, 1), (1, 32), (17, 1), (15, 15), (16, 16), (33, 35)] {
            let input = random_bytes(w * h * 3);
            let mut other = input.clone();
            for p in other.iter_mut().step_by(11) {
                *p ^= 255;
            }
            for kind in 1..=4 {
                let reference = matches!(kind, 2 | 3).then_some(other.as_slice());
                let data = forward(&input, w, kind, reference);
                assert_eq!(Some(data.len()), predicted_len(w, h, kind));
                assert_eq!(inverse(&data, w, h, kind, reference).unwrap(), input);
            }
        }
        for value in 0..=255 {
            for pred in 0..=255 {
                assert_eq!(restore(residual(value, pred), pred), value);
            }
        }
    }

    #[test]
    fn uses_matching_reference_and_preserves_unmatched_pixels() {
        let reference = random_bytes(32 * 16 * 3);
        let data = forward(&reference, 32, 2, Some(&reference));
        assert_eq!(&data[..4], &[64, 0, 64, 0]);
        assert!(data[4..].iter().all(|&b| b == 0));
        assert_eq!(
            inverse(&data, 32, 16, 2, Some(&reference)).unwrap(),
            reference
        );

        let mut right = reference.clone();
        for row in right.chunks_exact_mut(32 * 3) {
            row.copy_within(9.., 0);
            row[29 * 3..].fill(255);
        }
        let data = forward(&right, 32, 3, Some(&reference));
        assert_eq!(data[0], 4);
        assert_eq!(inverse(&data, 32, 16, 3, Some(&reference)).unwrap(), right);
    }

    #[test]
    fn motion_and_green_only_tiles() {
        let reference = random_bytes(32 * 32 * 3);
        let mut shifted = reference.clone();
        shifted.copy_within(..16 * 32 * 3, 16 * 32 * 3);
        let data = forward(&shifted, 32, 2, Some(&reference));
        assert_eq!(&data[4..8], &[64, 240, 64, 240]);
        assert_eq!(
            inverse(&data, 32, 32, 2, Some(&reference)).unwrap(),
            shifted
        );

        let mut grey = reference.clone();
        for pixel in grey.chunks_exact_mut(3) {
            pixel.fill(pixel[1]);
        }
        let data = forward(&grey, 32, 3, Some(&reference));
        assert_eq!(&data[..4], &[129; 4]);
        assert_eq!(inverse(&data, 32, 32, 3, Some(&reference)).unwrap(), grey);
    }

    #[test]
    fn rejects_invalid_map_dimensions_and_references() {
        assert_eq!(predicted_len(usize::MAX, 3, 2), None);
        assert_eq!(predicted_len(1, 0, 1), None);
        let pixel = [0; 3];
        assert!(inverse(&pixel, 1, 1, 0, None).is_err());
        assert!(inverse(&pixel, 1, 1, 2, Some(&pixel)).is_err());
        assert!(inverse(&[0; 5], 1, 1, 2, None).is_err());
        assert!(inverse(&[0; 4], 1, 1, 3, Some(&[])).is_err());
        for entry in [[0, 1], [128, 0], [63, 0], [64, 1], [64, 255]] {
            let mut bytes = [0; 5];
            bytes[..2].copy_from_slice(&entry);
            assert!(inverse(&bytes, 1, 1, 2, Some(&pixel)).is_err());
        }
        assert!(inverse(&[2, 0, 0, 0], 1, 1, 3, Some(&pixel)).is_err());
    }
}
