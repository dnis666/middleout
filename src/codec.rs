mod bits;
mod bwt;

use crate::invalid;
use bits::{Reader, Writer};
use std::io::Result;

fn move_to_front(seq: &mut [u8], decode: bool) {
    let mut order: [u8; 256] = std::array::from_fn(|i| i as u8);
    for b in seq {
        let rank = if decode {
            *b as usize
        } else {
            order.iter().position(|x| x == b).unwrap()
        };
        let symbol = order[rank];
        *b = if decode { symbol } else { rank as u8 };
        if rank != 0 {
            order.copy_within(..rank, 1);
            order[0] = symbol;
        }
    }
}

fn position_lists(seq: &[u8], symbols: &[(u8, u32)]) -> Vec<Vec<u32>> {
    let mut ranks = [0; 256];
    let mut lists = Vec::with_capacity(symbols.len());
    for (i, &(byte, frequency)) in symbols.iter().enumerate() {
        ranks[byte as usize] = i;
        lists.push(Vec::with_capacity(frequency as usize));
    }
    let mut tree = [0u32; 257];
    for (index, &byte) in seq.iter().enumerate() {
        let rank = ranks[byte as usize];
        let mut pos = index as u32;
        let mut i = rank;
        while i != 0 {
            pos -= tree[i];
            i &= i - 1;
        }
        lists[rank].push(pos);
        i = rank + 1;
        while i <= symbols.len() {
            tree[i] += 1;
            i += i & i.wrapping_neg();
        }
    }
    lists
}

fn payload(primary: u32, seq: &[u8]) -> Vec<u8> {
    let mut writer = Writer::default();
    writer.number(primary);
    let mut counts = [0u32; 256];
    for &b in seq {
        counts[b as usize] += 1;
    }
    let mut symbols: Vec<_> = counts
        .into_iter()
        .enumerate()
        .filter(|&(_, f)| f > 0)
        .map(|(b, f)| (b as u8, f))
        .collect();
    symbols.sort_unstable_by_key(|&(b, f)| (std::cmp::Reverse(f), b));
    writer.write(symbols.len() as u32 - 1, 8);
    for &(b, f) in &symbols {
        writer.write(u32::from(b), 8);
        writer.number(f);
    }
    if symbols.len() > 1 {
        let mut remaining = seq.len() as u32;
        let lists = position_lists(seq, &symbols);
        for list in &lists[..lists.len() - 1] {
            let count = list.len() as u32;
            if count * 2 <= remaining {
                writer.positions(list, 0, remaining);
            } else {
                let mut gaps = Vec::with_capacity((remaining - count) as usize);
                let mut start = 0;
                for &p in list {
                    gaps.extend(start..p);
                    start = p + 1;
                }
                gaps.extend(start..remaining);
                writer.positions(&gaps, 0, remaining);
            }
            remaining -= count;
        }
    }
    writer.finish()
}

pub(crate) fn encode(input: &[u8]) -> (bool, Vec<u8>) {
    if input.iter().all(|&b| b == input[0]) {
        return (false, payload(input.len() as u32, input));
    }
    let (primary, mut last) = bwt::forward(input);
    let direct = payload(primary, &last);
    move_to_front(&mut last, false);
    let mtf = payload(primary, &last);
    if mtf.len() < direct.len() {
        (true, mtf)
    } else {
        (false, direct)
    }
}

fn sequence(reader: &mut Reader<'_>, n: usize) -> Result<Vec<u8>> {
    let count = reader.read(8)? as usize + 1;
    let mut seen = [false; 256];
    let mut symbols = Vec::with_capacity(count);
    let mut total = 0;
    for _ in 0..count {
        let b = reader.read(8)? as u8;
        let f = reader.number()? as usize;
        if seen[b as usize] || f == 0 || f > n - total {
            return Err(invalid("invalid symbol table"));
        }
        seen[b as usize] = true;
        symbols.push((b, f));
        total += f;
    }
    if total != n {
        return Err(invalid("symbol frequencies do not sum to block length"));
    }

    let (last, mut size) = symbols.pop().unwrap();
    let mut remaining = n;
    let mut lists = Vec::with_capacity(symbols.len());
    for (byte, f) in symbols {
        let mut pos = vec![0; f.min(remaining - f)];
        reader.positions(&mut pos, 0, remaining as u32)?;
        lists.push((byte, f, pos));
        remaining -= f;
    }

    let mut seq = vec![last; n];
    for (byte, f, positions) in lists.into_iter().rev() {
        let mut read = size;
        size += f;
        let mut end = size;
        let complement = 2 * f > size;
        for p in positions.into_iter().rev() {
            let p = p as usize;
            if complement {
                seq[p + 1..end].fill(byte);
                read -= 1;
                seq[p] = seq[read];
            } else {
                let span = end - (p + 1);
                seq.copy_within(read - span..read, p + 1);
                read -= span;
                seq[p] = byte;
            }
            end = p;
        }
        if complement {
            seq[..end].fill(byte);
        }
    }
    Ok(seq)
}

pub(crate) fn decode(payload: &[u8], n: usize, mtf: bool, v1: bool) -> Result<Vec<u8>> {
    let mut reader = Reader::new(payload);
    let primary = reader.number()?;
    if primary == 0 || primary as usize > n {
        return Err(invalid("invalid BWT primary row"));
    }
    let mut rows = vec![0; if v1 && n >= 4096 { 7 } else { 0 }];
    for row in &mut rows {
        *row = reader.number()?;
        if *row == 0 || *row as usize > n || *row == primary {
            return Err(invalid("invalid BWT chain row"));
        }
    }
    let mut last = sequence(&mut reader, n)?;
    reader.finish()?;
    if mtf {
        move_to_front(&mut last, true);
    }
    bwt::inverse(last, primary, &rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascript_payloads() {
        let (primary, mut last) = bwt::forward(b"banana");
        assert_eq!(primary, 4);
        assert_eq!(last, b"annbaa");
        assert_eq!(
            payload(primary, &last),
            [0x18, 0x04, 0xc2, 0x2b, 0x70, 0x8c, 0x41, 0xcc]
        );
        move_to_front(&mut last, false);
        assert_eq!(
            payload(primary, &last),
            [0x18, 0x08, 0, 0x20, 0x10, 0x58, 0x42, 0xc6, 0x16, 0xe0, 0xde, 0x80]
        );
    }

    #[test]
    fn both_modes_across_alphabets() {
        let mut seed = 317u32;
        for n in [1, 2, 3, 13, 127, 255, 2048, 4095, 4096, 4097, 8191] {
            for alphabet in [1, 2, 3, 11, 137, 256] {
                let input: Vec<_> = (0..n)
                    .map(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((seed >> 8) % alphabet) as u8
                    })
                    .collect();
                let (primary, mut last) = bwt::forward(&input);
                let direct = payload(primary, &last);
                assert_eq!(decode(&direct, n, false, false).unwrap(), input);
                move_to_front(&mut last, false);
                let mtf = payload(primary, &last);
                assert_eq!(decode(&mtf, n, true, false).unwrap(), input);
                assert_eq!(
                    encode(&input),
                    if mtf.len() < direct.len() {
                        (true, mtf)
                    } else {
                        (false, direct)
                    }
                );
            }
        }
    }

    #[test]
    fn invalid_payloads() {
        let (_, mut bytes) = encode(&[97; 8]);
        assert!(decode(&bytes, 7, false, false).is_err());
        assert!(decode(&bytes[..bytes.len() - 1], 8, false, false).is_err());
        bytes.push(0);
        assert!(decode(&bytes, 8, false, false).is_err());
        bytes.pop();
        *bytes.last_mut().unwrap() |= 1;
        assert!(decode(&bytes, 8, false, false).is_err());
        assert!(decode(&[0xf8], 8, false, false).is_err());
        assert!(decode(&payload(4, &[97; 8]), 8, false, false).is_err());
        assert!(decode(&payload(1, b"abc"), 3, false, false).is_err());
    }

    #[test]
    fn malformed_tables_and_legacy_rows() {
        for table in [[(5, 4), (5, 4)], [(5, 0), (6, 8)], [(5, 7), (6, 2)]] {
            let mut writer = Writer::default();
            writer.number(8);
            writer.write(1, 8);
            for (symbol, count) in table {
                writer.write(symbol, 8);
                writer.number(count);
            }
            assert!(decode(&writer.finish(), 8, false, false).is_err());
        }
        for bad in [false, true] {
            let mut writer = Writer::default();
            writer.number(4097);
            for i in (1..=7).rev() {
                writer.number(i * 512 + u32::from(bad && i == 5));
            }
            writer.write(0, 8);
            writer.write(65, 8);
            writer.number(4097);
            let result = decode(&writer.finish(), 4097, false, true);
            if bad {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), vec![65; 4097]);
            }
        }
    }
}
