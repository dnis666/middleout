use crate::{archive, export::Encoder, restore, stereo, video};
use std::cell::RefCell;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};

#[link(wasm_import_module = "io")]
extern "C" {
    fn read_at(offset: u64, dst: *mut u8, count: usize) -> i32;
    fn write_at(offset: u64, src: *const u8, count: usize) -> i32;
    fn output(src: *const u8, len: usize);
    fn failure(src: *const u8, len: usize);
}

struct Handle {
    pos: u64,
    len: u64,
}

impl Handle {
    fn new(len: u64) -> Self {
        Self { pos: 0, len }
    }
}

impl Seek for Handle {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .ok_or_else(|| crate::invalid("seek outside file"))?;
        Ok(self.pos)
    }
}

impl Read for Handle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.len.saturating_sub(self.pos)) as usize;
        if n == 0 {
            return Ok(0);
        }
        if unsafe { read_at(self.pos, buf.as_mut_ptr(), n) } != n as i32 {
            return Err(io::Error::other("browser input read failed"));
        }
        self.pos += n as u64;
        Ok(n)
    }
}

impl Write for Handle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if unsafe { write_at(self.pos, buf.as_ptr(), buf.len()) } != buf.len() as i32 {
            return Err(io::Error::other("browser output write failed"));
        }
        self.pos += buf.len() as u64;
        self.len = self.len.max(self.pos);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn emit(data: &[u8]) {
    unsafe { output(data.as_ptr(), data.len()) }
}

fn run(f: impl FnOnce() -> io::Result<()>) -> i32 {
    if let Err(err) = f() {
        let s = err.to_string();
        unsafe { failure(s.as_ptr(), s.len()) };
        return 0;
    }
    1
}

enum Session {
    Video(video::Video<Handle>),
    Bytes(archive::RangeDecoder<Handle>),
}

struct Avc {
    encoder: Encoder,
    data: Vec<u8>,
}

thread_local! {
    static OPEN: RefCell<Option<Session>>=const {RefCell::new(None)};
    static AVC: RefCell<Option<Avc>> = const {RefCell::new(None)};
}

#[no_mangle]
pub extern "C" fn avc_start(width: usize, height: usize, frames: usize, motion: u32) -> *mut u8 {
    avc_close();
    if motion > 1 {
        return std::ptr::null_mut();
    }
    let Ok(mut encoder) = Encoder::new(width, height, frames, motion == 1) else {
        return std::ptr::null_mut();
    };
    let ptr = encoder.current.as_mut_ptr();
    AVC.set(Some(Avc {
        encoder,
        data: Vec::new(),
    }));
    ptr
}

#[no_mangle]
pub extern "C" fn avc_frame() -> usize {
    AVC.with_borrow_mut(|session| {
        let Some(Avc { encoder, data }) = session else {
            return 0;
        };
        data.clear();
        if encoder.encode_avc(data).is_err() {
            data.clear();
            return 0;
        }
        data.len()
    })
}

#[no_mangle]
pub extern "C" fn avc_data() -> *const u8 {
    AVC.with_borrow(|session| match session {
        Some(avc) if !avc.data.is_empty() => avc.data.as_ptr(),
        _ => std::ptr::null(),
    })
}

#[no_mangle]
pub extern "C" fn avc_selected() -> usize {
    AVC.with_borrow(|session| session.as_ref().map_or(0, |avc| avc.encoder.selected()))
}

#[no_mangle]
pub extern "C" fn avc_tried() -> usize {
    AVC.with_borrow(|session| session.as_ref().map_or(0, |avc| avc.encoder.tried()))
}

#[no_mangle]
pub extern "C" fn avc_close() {
    AVC.set(None);
}

#[no_mangle]
pub extern "C" fn convert(
    size: u64,
    op: u32,
    width: usize,
    height: usize,
    fps: u32,
    flags: u32,
) -> i32 {
    run(|| {
        OPEN.set(None);
        let mut input = Handle::new(size);
        let mut out = BufWriter::with_capacity(256 * 1024, Handle::new(0));
        match op {
            0 => archive::pack(&mut input, &mut out, false)?,
            1 => restore(input, &mut out)?,
            2 => video::encode(
                &mut input,
                &mut out,
                (width, height, fps),
                video::Options {
                    temporal: flags & 1 != 0,
                    cross: flags & 2 != 0,
                    fast: flags & 4 != 0,
                },
            )?,
            _ => return Err(crate::invalid("invalid operation")),
        }
        out.flush()
    })
}

#[no_mangle]
pub extern "C" fn inspect(size: u64) -> i32 {
    run(|| {
        OPEN.set(None);
        let mut input = Handle::new(size);
        let mut buf = Vec::new();
        let session = if stereo(&mut input)? {
            let video = video::Video::open(input)?;
            let s = video.spec;
            for v in [s.width as u32, s.height as u32, s.fps, s.frames as u32] {
                buf.extend(v.to_le_bytes());
            }
            buf.extend(s.original().to_le_bytes());
            Session::Video(video)
        } else {
            let mut decoder = archive::RangeDecoder::new(input)?;
            buf.resize(16, 0);
            buf.extend(decoder.total.to_le_bytes());
            buf.resize(24 + decoder.total.min(64) as usize, 0);
            decoder.read_at(0, &mut buf[24..])?;
            Session::Bytes(decoder)
        };
        OPEN.set(Some(session));
        emit(&buf);
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn fetch_bytes(offset: u64, length: usize) -> i32 {
    run(|| {
        OPEN.with_borrow_mut(|session| {
            match session {
                Some(Session::Video(v)) if length == 0 && offset < v.spec.frames as u64 => {
                    emit(v.frame(offset as usize)?)
                }
                Some(Session::Bytes(d))
                    if (1..=1024 * 1024).contains(&length) && offset < d.total =>
                {
                    let mut bytes = vec![0; length];
                    let n = d.read_at(offset, &mut bytes)?;
                    emit(&bytes[..n]);
                }
                _ => return Err(crate::invalid("invalid video frame or media range")),
            }
            Ok(())
        })
    })
}
