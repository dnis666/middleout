use super::{invalid, Result};

fn suffix_array(mut text: Vec<u32>, alphabet: usize) -> Vec<u32> {
    let n = text.len();
    text[n - 1] = 1;
    for i in (0..n - 1).rev() {
        let key = text[i] << 1;
        text[i] = key | u32::from(key < text[i + 1]);
    }
    let lms = |i: usize| i > 0 && text[i] & 1 == 1 && text[i - 1] & 1 == 0;
    let seeds: Vec<_> = (1..n).filter(|&i| lms(i)).map(|i| i as u32).collect();
    let mut offsets = vec![0; alphabet + 1];
    for &key in &text {
        offsets[(key >> 1) as usize + 1] += 1;
    }
    for i in 1..=alphabet {
        offsets[i] += offsets[i - 1];
    }

    let induce = |sa: &mut [u32], order: &[u32]| {
        const EMPTY: u32 = u32::MAX;
        sa.fill(EMPTY);
        let mut bucket = offsets[1..].to_vec();
        let symbol = |p: u32| (text[p as usize] >> 1) as usize;
        for &p in order.iter().rev() {
            let tail = &mut bucket[symbol(p)];
            *tail -= 1;
            sa[*tail] = p;
        }
        bucket.copy_from_slice(&offsets[..alphabet]);
        for i in 0..n {
            let p = sa[i];
            if p != EMPTY && p != 0 && text[p as usize - 1] & 1 == 0 {
                let head = &mut bucket[symbol(p - 1)];
                sa[*head] = p - 1;
                *head += 1;
            }
        }
        bucket.copy_from_slice(&offsets[1..]);
        for i in (0..n).rev() {
            let p = sa[i];
            if p != EMPTY && p != 0 && text[p as usize - 1] & 1 == 1 {
                let tail = &mut bucket[symbol(p - 1)];
                *tail -= 1;
                sa[*tail] = p - 1;
            }
        }
    };

    let mut sa = vec![0; n];
    induce(&mut sa, &seeds);
    if seeds.len() > 1 {
        let mut order: Vec<_> = sa.iter().copied().filter(|&i| lms(i as usize)).collect();
        let mut name = 0;
        sa[n - 1] = name;
        for pair in order.windows(2) {
            let (a, b) = (pair[0] as usize, pair[1] as usize);
            let mut d = 0;
            while text[a + d] == text[b + d] {
                if d > 0 && lms(a + d) {
                    break;
                }
                d += 1;
            }
            name += u32::from(text[a + d] != text[b + d]);
            sa[b] = name;
        }
        if name as usize + 1 < order.len() {
            let reduced = seeds.iter().map(|&p| sa[p as usize]).collect();
            order = suffix_array(reduced, name as usize + 1);
            for p in &mut order {
                *p = seeds[*p as usize];
            }
        }
        induce(&mut sa, &order);
    }
    sa
}

pub(super) fn forward(input: &[u8]) -> (u32, Vec<u8>) {
    let text = input.iter().map(|&b| u32::from(b) + 1).chain([0]).collect();
    let mut last = Vec::with_capacity(input.len());
    let mut primary = 0;
    for (row, p) in suffix_array(text, 257).into_iter().enumerate() {
        if p == 0 {
            primary = row as u32;
        } else {
            last.push(input[p as usize - 1]);
        }
    }
    (primary, last)
}

pub(super) fn inverse(mut last: Vec<u8>, primary: u32, rows: &[u32]) -> Result<Vec<u8>> {
    let n = last.len();
    let mut offsets = [0u32; 256];
    for &b in &last {
        offsets[b as usize] += 1;
    }
    if offsets[last[0] as usize] as usize == n {
        if primary as usize != n
            || rows
                .iter()
                .rev()
                .enumerate()
                .any(|(i, &r)| r as usize != (i + 1) * (n / 8))
        {
            return Err(invalid("invalid uniform BWT rows"));
        }
        return Ok(last);
    }
    let mut sum = 1;
    for offset in &mut offsets {
        let count = *offset;
        *offset = sum;
        sum += count;
    }
    let mut links = vec![0u32; n + 1];
    for (i, &b) in last.iter().enumerate() {
        let next = &mut offsets[b as usize];
        links[i + usize::from(i >= primary as usize)] = (*next << 8) | u32::from(b);
        *next += 1;
    }
    let mut row = 0;
    let mut end = n;
    for &expected in rows.iter().rev().chain([&primary]) {
        let start = if expected == primary { 0 } else { end - n / 8 };
        for byte in last[start..end].iter_mut().rev() {
            if row == primary {
                return Err(invalid("short BWT chain"));
            }
            let link = links[row as usize];
            row = link >> 8;
            *byte = link as u8;
        }
        if row != expected {
            return Err(invalid("invalid BWT row"));
        }
        end = start;
    }
    Ok(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_match_lexicographic_order() {
        for n in 1..256 {
            let mut text: Vec<_> = (0..n)
                .map(|i| 1 + ((i * i * 11 + i * 17 + n) % (n % 17 + 1)))
                .collect();
            text.push(0);
            let mut expected: Vec<_> = (0..=n).collect();
            expected.sort_unstable_by_key(|&i| &text[i as usize..]);
            assert_eq!(suffix_array(text, 18), expected);
        }
    }
}
