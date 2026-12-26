use super::Macroblock;

pub(super) type Vector = (i32, i32);
pub(super) const ZERO: Vector = (0, 0);

pub(super) fn predictors(vectors: &[Option<Vector>], cols: usize, i: usize) -> (Vector, Vector) {
    let x = i % cols;
    let a = if x > 0 { vectors[i - 1] } else { None };
    let b = if i >= cols { vectors[i - cols] } else { None };
    let c = if i < cols {
        None
    } else if x + 1 < cols {
        vectors[i - cols + 1]
    } else if x > 0 {
        vectors[i - cols - 1]
    } else {
        None
    };
    let median = |a: i32, b: i32, c: i32| a.clamp(b.min(c), b.max(c));
    let pred = match (a, b, c) {
        (Some(v), None, None) | (None, Some(v), None) | (None, None, Some(v)) => v,
        _ => {
            let [a, b, c] = [a, b, c].map(|v| v.unwrap_or(ZERO));
            (median(a.0, b.0, c.0), median(a.1, b.1, c.1))
        }
    };
    let skip = if x == 0 || i < cols || a == Some(ZERO) || b == Some(ZERO) {
        ZERO
    } else {
        pred
    };
    (pred, skip)
}

pub(super) struct Reference<'a> {
    pub frame: &'a [u8],
    pub width: usize,
    pub x: usize,
    pub y: usize,
}

impl Reference<'_> {
    fn position(&self, (dx, dy): Vector) -> Option<(usize, usize)> {
        let x = (self.x * 16).checked_add_signed(dx as isize)?;
        let y = (self.y * 16).checked_add_signed(dy as isize)?;
        let height = self.frame.len() * 2 / 3 / self.width;
        (x + 16 <= self.width && y + 16 <= height).then_some((x, y))
    }

    pub fn predict(&self, vector: Vector, mb: &mut Macroblock) -> bool {
        let Some((x, y)) = self.position(vector) else {
            return false;
        };
        let w = self.width;
        for row in 0..16 {
            let i = (y + row) * w + x;
            mb[16 * row..16 * row + 16].copy_from_slice(&self.frame[i..i + 16]);
        }
        let pixels = self.frame.len() * 2 / 3;
        let dx = x % 2;
        let dy = (y % 2) * w / 2;
        for (plane, start) in [(pixels, 256), (pixels + pixels / 4, 320)] {
            for row in 0..8 {
                let off = plane + (y / 2 + row) * (w / 2) + x / 2;
                for k in 0..8 {
                    let j = off + k;
                    let sum = u16::from(self.frame[j])
                        + u16::from(self.frame[j + dx])
                        + u16::from(self.frame[j + dy])
                        + u16::from(self.frame[j + dx + dy]);
                    mb[start + 8 * row + k] = ((sum + 2) / 4) as u8;
                }
            }
        }
        true
    }

    pub fn diamond(&self, src: &Macroblock, pred: Vector) -> Vector {
        let mut best = (u32::MAX, ZERO);
        let score = |mv: Vector, best: &mut (u32, Vector)| {
            let Some((x, y)) = self.position(mv) else {
                return;
            };
            let mut cost = 0;
            for row in 0..16 {
                let off = (y + row) * self.width + x;
                for col in 0..16 {
                    cost += u32::from(src[row * 16 + col].abs_diff(self.frame[off + col]));
                }
                if cost >= best.0 {
                    return;
                }
            }
            *best = (cost, mv);
        };
        score(ZERO, &mut best);
        if pred != ZERO {
            score(pred, &mut best);
        }
        for step in [8, 4, 2, 1] {
            for _ in 0..4 {
                if best.0 == 0 {
                    return best.1;
                }
                let (x, y) = best.1;
                for mv in [(x - step, y), (x + step, y), (x, y - step), (x, y + step)] {
                    if mv.0.abs() <= 63 && mv.1.abs() <= 127 {
                        score(mv, &mut best);
                    }
                }
                if best.1 == (x, y) {
                    break;
                }
            }
        }
        best.1
    }
}
