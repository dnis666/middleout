use middleout::{inspect, pack, stream_pcm, unpack, Pcm, PcmSink};
use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, Read};
use std::sync::atomic::AtomicBool;
use tempfile::tempdir;

fn chunk(bytes: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    bytes.extend(tag);
    bytes.extend((body.len() as u32).to_le_bytes());
    bytes.extend(body);
    if body.len() % 2 == 1 {
        bytes.push(0xa5);
    }
}

fn wave(pcm: Pcm, samples: &[i32]) -> Vec<u8> {
    let width = pcm.bits / 8;
    let frame = width * pcm.channels;
    let mut fmt = vec![1, 0];
    fmt.extend(pcm.channels.to_le_bytes());
    fmt.extend(pcm.rate.to_le_bytes());
    fmt.extend((pcm.rate * frame as u32).to_le_bytes());
    fmt.extend(frame.to_le_bytes());
    fmt.extend(pcm.bits.to_le_bytes());
    let mut data = Vec::new();
    for sample in samples {
        data.extend(&sample.to_le_bytes()[..width as usize]);
    }
    let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
    chunk(&mut bytes, b"fmt ", &fmt);
    chunk(&mut bytes, b"JUNK", b"start");
    chunk(&mut bytes, b"data", &data);
    chunk(&mut bytes, b"abcd", b"unrecognized!");
    chunk(&mut bytes, b"LIST", b"INFOINAM\x03\0\0\0abc\0");
    let len = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&len.to_le_bytes());
    bytes.extend(b"outside RIFF\xff");
    bytes
}

struct Counted<'a, R>(R, &'a Cell<usize>);

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.0.read(buf)?;
        self.1.set(self.1.get() + len);
        Ok(len)
    }
}

struct Compare<'a> {
    pcm: Pcm,
    expected: &'a [i32],
    consumed: &'a Cell<usize>,
    first_write: Option<usize>,
}

impl PcmSink for Compare<'_> {
    fn start(&mut self, pcm: Pcm) -> io::Result<()> {
        assert_eq!(pcm, self.pcm);
        Ok(())
    }

    fn write(&mut self, samples: &[i32]) -> io::Result<()> {
        assert!(!samples.is_empty());
        assert_eq!(samples.len() % self.pcm.channels as usize, 0);
        assert!(samples.len() <= 4096);
        self.first_write.get_or_insert(self.consumed.get());
        let (reference, rest) = self.expected.split_at(samples.len());
        assert_eq!(samples, reference);
        self.expected = rest;
        Ok(())
    }
}

fn compare(reader: impl Read, len: usize, pcm: Pcm, expected: &[i32]) -> usize {
    let consumed = Cell::new(0);
    let mut sink = Compare {
        pcm,
        expected,
        consumed: &consumed,
        first_write: None,
    };
    stream_pcm(
        Counted(reader, &consumed),
        &AtomicBool::new(false),
        &mut sink,
    )
    .unwrap();
    assert!(sink.expected.is_empty());
    assert_eq!(consumed.get(), len);
    sink.first_write.unwrap()
}

fn blocks(bytes: &[u8]) -> Vec<(u8, usize)> {
    fn len(bytes: &[u8], pos: &mut usize) -> usize {
        let mut n = 0;
        for i in 0..10 {
            let byte = bytes[*pos];
            *pos += 1;
            n |= ((byte & 127) as usize) << (7 * i);
            if byte < 128 {
                return n;
            }
        }
        panic!("bad fixture")
    }
    assert_eq!(&bytes[..5], b"MOUT\x02");
    let mut pos = 5;
    let mut left = len(bytes, &mut pos);
    let mut blocks = Vec::new();
    while left > 0 {
        let mode = bytes[pos];
        pos += 1;
        let n = len(bytes, &mut pos);
        left -= n;
        let payload = if mode == 0 { n } else { len(bytes, &mut pos) };
        pos += payload + 4;
        blocks.push((mode, pos));
    }
    assert_eq!(pos, bytes.len());
    blocks
}

#[test]
fn plays_mixed_blocks_before_the_last_audio_block_is_read() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("no-extension");
    let archive = dir.path().join("moved.mo");
    let dest = dir.path().join("restored.wav");
    let pcm = Pcm {
        bits: 24,
        channels: 2,
        rate: 48000,
    };
    let frames = 256 * 1024 / 6;
    let mut samples = Vec::new();
    for i in 0..frames {
        samples.extend([
            ((8_388_607 + i * 53) << 8) >> 8,
            ((-8_388_608 - i * 101) << 8) >> 8,
        ]);
    }
    samples.extend(vec![0; frames as usize * 2]);
    let mut random = 783u32;
    for _ in 0..2 * frames {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        samples.push(random as i32 >> 8);
    }
    let original = wave(pcm, &samples);
    fs::write(&source, &original).unwrap();
    let sizes = pack(&source, &archive, false).unwrap();
    assert!(sizes.archive < sizes.original);
    fs::remove_file(&source).unwrap();
    assert_eq!(inspect(&archive).unwrap().1, Some(pcm));
    let first = compare(
        File::open(&archive).unwrap(),
        sizes.archive as usize,
        pcm,
        &samples,
    );
    let mut packed = fs::read(&archive).unwrap();
    let layout = blocks(&packed);
    println!(
        "{} samples, first write after {first}/{} bytes, (mode, end) {layout:?}",
        samples.len(),
        packed.len()
    );
    assert_eq!(layout.len(), 5);
    assert!(layout[1].0 >= 3);
    assert_eq!(layout[2].0, 1);
    assert_eq!(layout[3].0, 0);
    assert_eq!(first, layout[1].1);
    unpack(&archive, &dest).unwrap();
    assert_eq!(fs::read(dest).unwrap(), original);

    let consumed = Cell::new(0);
    let mut sink = Compare {
        pcm,
        expected: &samples,
        consumed: &consumed,
        first_write: None,
    };
    packed[layout[2].1 - 1] ^= 1;
    assert!(stream_pcm(&packed[..], &AtomicBool::new(false), &mut sink).is_err());
    assert_eq!(sink.expected.len(), frames as usize * 4);
}

#[test]
fn all_widths_layouts_and_unfiltered_archives() {
    for (bits, peak) in [(16, 32767), (24, 8_388_607)] {
        for channels in [1, 2] {
            let pcm = Pcm {
                bits,
                channels,
                rate: 44100,
            };
            let mut samples = [-peak - 1, peak, -1, 0, 1].repeat(201 * channels as usize);
            if channels == 2 {
                samples[2] = peak;
                samples[3] = -peak - 1;
            }
            let original = wave(pcm, &samples);
            let dir = tempdir().unwrap();
            let source = dir.path().join("audio.dat");
            fs::write(&source, &original).unwrap();
            for generic in [false, true] {
                let file = dir.path().join(format!("test-{generic}.mo"));
                let dest = dir.path().join(format!("restored-{generic}"));
                pack(&source, &file, generic).unwrap();
                let bytes = fs::read(&file).unwrap();
                if generic {
                    assert!(blocks(&bytes).iter().all(|(mode, _)| *mode <= 2));
                }
                compare(&bytes[..], bytes.len(), pcm, &samples);
                unpack(&file, &dest).unwrap();
                assert_eq!(fs::read(dest).unwrap(), original);
            }
        }
    }
}

#[test]
fn unsupported_and_malformed_wave_fall_back_to_generic() {
    let pcm = Pcm {
        bits: 16,
        channels: 2,
        rate: 48000,
    };
    let wave = wave(pcm, &[13; 512]);
    for (pos, value) in [
        (3, b'X'),
        (7, 127),
        (20, 3),
        (22, 6),
        (24, 1),
        (28, 1),
        (32, 2),
        (34, 8),
        (43, 255),
        (54, 1),
    ] {
        let mut bytes = wave.clone();
        bytes[pos] = value;
        let dir = tempdir().unwrap();
        let source = dir.path().join("bad.wav");
        let archive = dir.path().join("generic.mo");
        let dest = dir.path().join("back");
        fs::write(&source, &bytes).unwrap();
        pack(&source, &archive, false).unwrap();
        assert_eq!(inspect(&archive).unwrap().1, None, "offset {pos}");
        let layout = blocks(&fs::read(&archive).unwrap());
        assert_eq!(layout.len(), 1);
        assert!(layout[0].0 < 3);
        unpack(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest).unwrap(), bytes);
    }
}

#[test]
fn v1_frames_can_cross_block_boundaries() {
    let pcm = Pcm {
        channels: 2,
        bits: 24,
        rate: 32000,
    };
    let samples = [123, -123, -8_388_608, 8_388_607].repeat(16);
    let bytes = wave(pcm, &samples);
    let mut archive = b"MOUT\x01".to_vec();
    archive.extend([bytes.len() as u8 | 128, (bytes.len() >> 7) as u8]);
    for block in bytes.chunks(7) {
        archive.extend([0, block.len() as u8]);
        archive.extend(block);
    }
    archive.extend(crc32fast::hash(&bytes).to_le_bytes());
    assert!(compare(&archive[..], archive.len(), pcm, &samples) < archive.len() / 2);
}

#[test]
fn extended_integer_pcm_and_real_float_fallback() {
    let pcm = Pcm {
        bits: 24,
        channels: 2,
        rate: 44100,
    };
    let samples = [8_388_607, -8_388_608, -1, 0].repeat(75);
    let mut extended = wave(pcm, &samples);
    extended[16] = 40;
    extended[20..22].copy_from_slice(&0xfffeu16.to_le_bytes());
    let extension = [
        22, 0, 24, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113,
    ];
    extended.splice(36..36, extension);
    let len = u32::from_le_bytes(extended[4..8].try_into().unwrap()) + 24;
    extended[4..8].copy_from_slice(&len.to_le_bytes());

    let mut float = wave(Pcm { bits: 32, ..pcm }, &[0.25f32.to_bits() as i32; 128]);
    float[20] = 3;
    let eight = wave(
        Pcm {
            bits: 8,
            channels: 1,
            ..pcm
        },
        &[128; 255],
    );
    for (original, supported) in [(extended, true), (float, false), (eight, false)] {
        let dir = tempdir().unwrap();
        let source = dir.path().join("raw");
        let archive = dir.path().join("moved");
        let dest = dir.path().join("restored");
        fs::write(&source, &original).unwrap();
        pack(&source, &archive, false).unwrap();
        assert_eq!(inspect(&archive).unwrap().1.is_some(), supported);
        if supported {
            let bytes = fs::read(&archive).unwrap();
            compare(&bytes[..], bytes.len(), pcm, &samples);
        }
        unpack(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest).unwrap(), original);
    }
}
