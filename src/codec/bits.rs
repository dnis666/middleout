use super::{invalid, Result};

#[derive(Default)]
pub(super) struct Writer {
    bytes: Vec<u8>,
    acc: u32,
    bits: u32,
}

impl Writer {
    pub fn write(&mut self, value: u32, width: u32) {
        self.acc = (self.acc << width) | value;
        self.bits += width;
        while self.bits >= 8 {
            self.bits -= 8;
            self.bytes.push((self.acc >> self.bits) as u8);
        }
    }

    pub fn number(&mut self, value: u32) {
        let width = u32::BITS - value.leading_zeros();
        self.write(width, 5);
        if width > 1 {
            self.write(value - (1 << (width - 1)), width - 1);
        }
    }

    fn bounded(&mut self, value: u32, range: u32) {
        let width = range.ilog2();
        let cut = (2 << width) - range;
        if value < cut {
            self.write(value, width);
        } else {
            self.write(value + cut, width + 1);
        }
    }

    pub fn positions(&mut self, pos: &[u32], lo: u32, end: u32) {
        let slack = end - lo - pos.len() as u32;
        if pos.is_empty() || slack == 0 {
            return;
        }
        let mid = (pos.len() - 1) / 2;
        let value = pos[mid];
        self.bounded(value - lo - mid as u32, slack + 1);
        self.positions(&pos[..mid], lo, value);
        self.positions(&pos[mid + 1..], value + 1, end);
    }

    pub fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push((self.acc << (8 - self.bits)) as u8);
        }
        self.bytes
    }
}

pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    acc: u32,
    bits: u32,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            acc: 0,
            bits: 0,
        }
    }

    pub fn read(&mut self, width: u32) -> Result<u32> {
        while self.bits < width {
            let (&next, rest) = self
                .bytes
                .split_first()
                .ok_or_else(|| invalid("truncated bitstream"))?;
            self.bytes = rest;
            self.acc = (self.acc << 8) | u32::from(next);
            self.bits += 8;
        }
        self.bits -= width;
        let value = self.acc >> self.bits;
        self.acc &= (1 << self.bits) - 1;
        Ok(value)
    }

    pub fn number(&mut self) -> Result<u32> {
        match self.read(5)? {
            width @ 0..=1 => Ok(width),
            width @ 2..=24 => Ok((1 << (width - 1)) | self.read(width - 1)?),
            _ => Err(invalid("invalid integer width")),
        }
    }

    fn bounded(&mut self, range: u32) -> Result<u32> {
        let width = range.ilog2();
        let cut = (2 << width) - range;
        let prefix = self.read(width)?;
        if prefix < cut {
            Ok(prefix)
        } else {
            Ok((prefix << 1 | self.read(1)?) - cut)
        }
    }

    pub fn positions(&mut self, pos: &mut [u32], lo: u32, end: u32) -> Result<()> {
        let slack = end - lo - pos.len() as u32;
        if slack == 0 {
            for (p, value) in pos.iter_mut().zip(lo..end) {
                *p = value;
            }
        } else if !pos.is_empty() {
            let mid = (pos.len() - 1) / 2;
            let value = lo + mid as u32 + self.bounded(slack + 1)?;
            pos[mid] = value;
            self.positions(&mut pos[..mid], lo, value)?;
            self.positions(&mut pos[mid + 1..], value + 1, end)?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        if !self.bytes.is_empty() || self.acc != 0 {
            return Err(invalid("trailing payload bytes or nonzero padding"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_edges_and_full_width() {
        let ranges = (1..=1024).chain([1 << 23, 0xff_ffff]);
        let mut writer = Writer::default();
        for n in ranges.clone() {
            for v in [0, n / 2, n - 1] {
                writer.bounded(v, n);
            }
        }
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        for n in ranges {
            for v in [0, n / 2, n - 1] {
                assert_eq!(reader.bounded(n).unwrap(), v);
            }
        }
        reader.finish().unwrap();
    }
}
