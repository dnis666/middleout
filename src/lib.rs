mod ans;
mod archive;
mod export;
mod predict;
mod video;
#[cfg(target_arch = "wasm32")]
mod wasm;
#[cfg(not(target_arch = "wasm32"))]
mod web;
#[cfg(not(target_arch = "wasm32"))]
pub use export::io::run as export_mov;
pub use predict::temporal_offsets;
#[cfg(not(target_arch = "wasm32"))]
pub use video::{pack_stereo, trial, Options as StereoOptions, VideoSpec};
#[cfg(not(target_arch = "wasm32"))]
pub use web::serve;
mod codec;
#[cfg(not(target_arch = "wasm32"))]
mod device;
mod wave;

#[cfg(not(target_arch = "wasm32"))]
pub use device::play;
pub use wave::Pcm;

use archive::Decoder;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::io::BufWriter;
use std::io::{self, Read, Seek, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use tempfile::NamedTempFile;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Debug, Copy, Clone)]
pub struct Sizes {
    pub original: u64,
    pub archive: u64,
}

impl Sizes {
    pub fn change(self) -> String {
        if self.original == 0 {
            return format!("+{} bytes (empty input)", self.archive);
        }
        let pct = 100.0 * (self.archive as f64 / self.original as f64 - 1.0);
        if self.archive > self.original && pct < 0.005 {
            "up <0.01%".into()
        } else if self.archive < self.original && pct > -0.005 {
            "down <0.01%".into()
        } else {
            format!("{pct:+.2}%")
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn publish(
    source: &Path,
    destination: &Path,
    write: impl FnOnce(File, &mut BufWriter<&mut File>) -> io::Result<()>,
) -> io::Result<(u64, u64)> {
    let input = File::open(source)?;
    let info = input.metadata()?;
    if !info.is_file() {
        return Err(invalid("expected a regular input file"));
    }
    if destination.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} already exists, choose a new output path",
                destination.display()
            ),
        ));
    }
    let dir = destination.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(dir)?;
    {
        let mut writer = BufWriter::new(temp.as_file_mut());
        write(input, &mut writer)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    let written = temp.as_file().metadata()?.len();
    temp.persist_noclobber(destination).map_err(|e| e.error)?;
    Ok((info.len(), written))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn pack(source: &Path, destination: &Path, generic: bool) -> io::Result<Sizes> {
    let (original, archive) = publish(source, destination, |mut input, out| {
        archive::pack(&mut input, out, generic)
    })?;
    Ok(Sizes { original, archive })
}

fn stereo(input: &mut (impl Read + Seek)) -> io::Result<bool> {
    let mut header = [0; 5];
    input.read_exact(&mut header)?;
    input.rewind()?;
    Ok(matches!(&header, b"MOUT\x03" | b"MOUT\x04"))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn video_info(path: &Path) -> io::Result<Option<VideoSpec>> {
    let mut file = File::open(path)?;
    if stereo(&mut file)? {
        return Ok(Some(video::Video::open(file)?.spec));
    }
    Ok(None)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn unpack(source: &Path, destination: &Path) -> io::Result<Sizes> {
    let (archive, original) = publish(source, destination, |input, out| restore(input, out))?;
    Ok(Sizes { original, archive })
}

fn skip(reader: &mut impl Read, mut len: u64, stop: &AtomicBool) -> io::Result<()> {
    let mut buf = [0; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if len == 0 {
            return Ok(());
        }
        let n = len.min(buf.len() as u64) as usize;
        reader.read_exact(&mut buf[..n])?;
        len -= n as u64;
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn inspect(path: &Path) -> io::Result<(Sizes, Option<Pcm>)> {
    let mut input = File::open(path)?;
    let archive = input.metadata()?.len();
    if stereo(&mut input)? {
        let original = video::Video::open(input)?.spec.original();
        return Ok((Sizes { original, archive }, None));
    }
    let mut decoder = Decoder::new(input)?;
    let original = decoder.total;
    let wave = wave::locate(&mut decoder, original, |src, len| {
        skip(src, len, &AtomicBool::new(false))
    })?;
    Ok((
        Sizes { original, archive },
        wave.map(|region| region.format),
    ))
}

pub trait PcmSink {
    fn start(&mut self, format: Pcm) -> io::Result<()>;
    fn write(&mut self, samples: &[i32]) -> io::Result<()>;
}

pub fn stream_pcm(
    archive: impl Read,
    stop: &AtomicBool,
    sink: &mut impl PcmSink,
) -> io::Result<()> {
    let mut decoder = Decoder::new(archive)?;
    let total = decoder.total;
    let wave = wave::locate(&mut decoder, total, |src, len| skip(src, len, stop))?
        .ok_or_else(|| invalid("playback requires a 16/24-bit mono or stereo PCM WAVE"))?;
    let frame = wave.format.frame_bytes();
    let width = usize::from(wave.format.bits / 8);
    let mut left = wave.len;
    let mut buffer = [0; 8192];
    let mut samples = Vec::with_capacity(buffer.len() / width);
    let mut carried = 0;
    sink.start(wave.format)?;
    while left > 0 {
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = left.min((buffer.len() - carried) as u64) as usize;
        let n = decoder.read(&mut buffer[carried..carried + count])?;
        if n == 0 {
            return Err(invalid("incomplete PCM data"));
        }
        left -= n as u64;
        let filled = carried + n;
        carried = filled % frame;
        let end = filled - carried;
        if end > 0 {
            samples.clear();
            samples.extend(buffer[..end].chunks_exact(width).map(wave::signed_sample));
            sink.write(&samples)?;
            buffer.copy_within(end..filled, 0);
        }
    }
    skip(&mut decoder, total - wave.start - wave.len, stop)
}

fn restore(mut input: impl Read + Seek, out: &mut impl Write) -> io::Result<()> {
    if stereo(&mut input)? {
        return video::Video::open(input)?.restore(out);
    }
    io::copy(&mut Decoder::new(input)?, out)?;
    Ok(())
}
