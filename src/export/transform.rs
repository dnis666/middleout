pub(super) type Block = [i32; 16];

const SCALE: Block = [
    10, 13, 10, 13, 13, 16, 13, 16, 10, 13, 10, 13, 13, 16, 13, 16,
];

fn rows(x: Block, f: impl Fn(i32, i32, i32, i32) -> [i32; 4]) -> Block {
    let mut out = [0; 16];
    for i in 0..4 {
        let [a, b, c, d] = f(x[4 * i], x[4 * i + 1], x[4 * i + 2], x[4 * i + 3]);
        out[i] = a;
        out[i + 4] = b;
        out[i + 8] = c;
        out[i + 12] = d;
    }
    out
}

fn forward(x: Block) -> Block {
    let pass = |a, b, c, d| {
        [
            5 * (a + b + c + d),
            8 * (a - d) + 4 * (b - c),
            5 * (a - b - c + d),
            4 * (a - d) - 8 * (b - c),
        ]
    };
    rows(rows(x, pass), pass)
}

fn inverse(x: Block) -> Block {
    let pass = |a, b, c, d| {
        let (p, q, r, s) = (a + c, a - c, (b >> 1) - d, b + (d >> 1));
        [p + s, q + r, q - r, p - s]
    };
    rows(rows(x, pass), pass)
}

fn divide(x: i32, d: i32) -> i32 {
    (x + x.signum() * (d / 2)) / d
}

fn distance(target: &Block, scaled: Block) -> i32 {
    inverse(scaled)
        .iter()
        .zip(target)
        .map(|(&actual, &want)| {
            let error = actual - 64 * want;
            let excess = (error - error.clamp(-32, 31)).abs();
            excess * excess
        })
        .sum()
}

fn exact(target: &Block, coefficients: Block, dc: Option<i32>) -> Option<Block> {
    let mut levels: Block = std::array::from_fn(|i| divide(coefficients[i] * 4, 25 * SCALE[i]));
    let mut scaled = std::array::from_fn(|i| levels[i] * SCALE[i]);
    if let Some(dc) = dc {
        scaled[0] = dc;
        levels[0] = 0;
    }
    let mut score = distance(target, scaled);
    for _ in 0..6 {
        if score == 0 {
            break;
        }
        let mut best = None;
        for i in usize::from(dc.is_some())..16 {
            for delta in [-1, 1] {
                let mut alt = scaled;
                alt[i] += delta * SCALE[i];
                let next = distance(target, alt);
                if next < score {
                    best = Some((i, delta));
                    score = next;
                }
                if score == 0 {
                    break;
                }
            }
            if score == 0 {
                break;
            }
        }
        let (i, delta) = best?;
        scaled[i] += delta * SCALE[i];
        levels[i] += delta;
    }
    if score != 0 {
        return None;
    }
    Some([0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15].map(|i| levels[i]))
}

pub(super) fn luma(diff: &Block) -> Option<Block> {
    exact(diff, forward(*diff), None)
}

fn hadamard([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

pub(super) fn chroma(diff: &[Block], ac: &mut [Block]) -> Option<[i32; 4]> {
    let coefficients: [Block; 4] = std::array::from_fn(|i| forward(diff[i]));
    let sums = coefficients.map(|c| c[0] / 25);
    let levels = hadamard(sums).map(|x| divide(x, 5));
    for (i, dc) in hadamard(levels).into_iter().enumerate() {
        ac[i] = exact(&diff[i], coefficients[i], Some(5 * dc))?;
    }
    Some(levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_dc_levels() {
        for value in -255..=255 {
            let levels = luma(&[value; 16]).unwrap();
            assert_eq!((10 * levels[0] + 32) >> 6, value);
            assert_eq!(levels[1..], [0; 15]);
            let mut ac = [[0; 16]; 4];
            let dc = chroma(&[[value; 16]; 4], &mut ac).unwrap();
            assert_eq!((5 * dc[0] + 32) >> 6, value);
            assert_eq!(ac, [[0; 16]; 4]);
        }
    }
}
