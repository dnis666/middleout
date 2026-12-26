use crate::{stream_pcm, Pcm, PcmSink};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_queue::ArrayQueue;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

type Frame = [f32; 2];

pub fn play(path: &Path, stop: &AtomicBool) -> Result<()> {
    let mut sink = DeviceSink { stop, output: None };
    let result = stream_pcm(File::open(path)?, stop, &mut sink).and_then(|_| sink.drain());
    if stop.load(Ordering::Relaxed) {
        Ok(())
    } else {
        result
    }
}

struct DeviceSink<'a> {
    stop: &'a AtomicBool,
    output: Option<Output>,
}

struct Output {
    _stream: cpal::Stream,
    queue: Arc<Queue>,
    converter: Converter,
}

impl PcmSink for DeviceSink<'_> {
    fn start(&mut self, format: Pcm) -> Result<()> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| Error::other("no default audio output device"))?;
        let config = device.default_output_config().map_err(Error::other)?;
        let build = match config.sample_format() {
            SampleFormat::F32 => build_stream::<f32>,
            SampleFormat::F64 => build_stream::<f64>,
            SampleFormat::I8 => build_stream::<i8>,
            SampleFormat::I16 => build_stream::<i16>,
            SampleFormat::I32 => build_stream::<i32>,
            SampleFormat::I64 => build_stream::<i64>,
            SampleFormat::U8 => build_stream::<u8>,
            SampleFormat::U16 => build_stream::<u16>,
            SampleFormat::U32 => build_stream::<u32>,
            SampleFormat::U64 => build_stream::<u64>,
            _ => return Err(Error::other("unsupported audio device format")),
        };
        let rate = config.sample_rate().0;
        if rate == 0 || config.channels() == 0 {
            return Err(Error::other("invalid audio device configuration"));
        }
        let queue = Arc::new(Queue::new());
        let stream = build(&device, config.config(), queue.clone())?;
        stream.play().map_err(Error::other)?;
        self.output = Some(Output {
            _stream: stream,
            queue,
            converter: Converter::new(format, rate),
        });
        Ok(())
    }

    fn write(&mut self, samples: &[i32]) -> Result<()> {
        let output = self
            .output
            .as_mut()
            .ok_or_else(|| Error::other("no audio stream"))?;
        let queue = &output.queue;
        output
            .converter
            .convert(samples, |frame| queue.send(Some(frame), self.stop))?;
        if !samples.is_empty() {
            queue.wait(self.stop, || queue.started.load(Ordering::Relaxed))?;
        }
        Ok(())
    }
}

impl DeviceSink<'_> {
    fn drain(&self) -> Result<()> {
        if let Some(output) = &self.output {
            let queue = &output.queue;
            output
                .converter
                .finish(|frame| queue.send(Some(frame), self.stop))?;
            queue.send(None, self.stop)?;
            queue.wait(self.stop, || {
                queue.end.get().is_some_and(|end| Instant::now() >= *end)
            })?;
        }
        Ok(())
    }
}

struct Queue {
    frames: ArrayQueue<Option<Frame>>,
    started: AtomicBool,
    end: OnceLock<Instant>,
    error: OnceLock<cpal::StreamError>,
}

impl Queue {
    fn new() -> Self {
        Self {
            frames: ArrayQueue::new(16_384),
            started: AtomicBool::new(false),
            end: OnceLock::new(),
            error: OnceLock::new(),
        }
    }

    fn send(&self, frame: Option<Frame>, stop: &AtomicBool) -> Result<()> {
        self.wait(stop, || self.frames.push(frame).is_ok())
    }

    fn fill<T: SizedSample + FromSample<f32>>(
        &self,
        out: &mut [T],
        channels: usize,
    ) -> Option<usize> {
        out.fill(T::EQUILIBRIUM);
        for (i, frame) in out.chunks_exact_mut(channels).enumerate() {
            let Some([l, r]) = self.frames.pop()? else {
                return Some(i);
            };
            if channels == 1 {
                frame[0] = T::from_sample((l + r) * 0.5);
            } else {
                frame[0] = T::from_sample(l);
                frame[1] = T::from_sample(r);
            }
            if i == 0 {
                self.started.store(true, Ordering::Relaxed);
            }
        }
        None
    }

    fn wait(&self, stop: &AtomicBool, ready: impl Fn() -> bool) -> Result<()> {
        let start = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(ErrorKind::Interrupted.into());
            }
            if let Some(error) = self.error.get() {
                return Err(Error::other(error.to_string()));
            }
            if ready() {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(Error::new(ErrorKind::TimedOut, "audio output stalled"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    queue: Arc<Queue>,
) -> Result<cpal::Stream> {
    let errors = queue.clone();
    let channels = usize::from(config.channels);
    let rate = f64::from(config.sample_rate.0);
    device
        .build_output_stream(
            &config,
            move |out: &mut [T], info| {
                if let Some(i) = queue.fill(out, channels) {
                    let time = info.timestamp();
                    let delay = time
                        .playback
                        .duration_since(&time.callback)
                        .unwrap_or_default();
                    let _ = queue
                        .end
                        .set(Instant::now() + delay + Duration::from_secs_f64(i as f64 / rate));
                }
            },
            move |error| {
                let _ = errors.error.set(error);
            },
            None,
        )
        .map_err(Error::other)
}

struct Converter {
    format: Pcm,
    output_rate: u64,
    phase: u64,
    last: Option<Frame>,
}

impl Converter {
    fn new(format: Pcm, output_rate: u32) -> Self {
        Self {
            format,
            output_rate: output_rate.into(),
            phase: 0,
            last: None,
        }
    }

    fn convert(
        &mut self,
        samples: &[i32],
        mut emit: impl FnMut(Frame) -> Result<()>,
    ) -> Result<()> {
        let scale = (1 << (self.format.bits - 1)) as f32;
        let step = u64::from(self.format.rate);
        for input in samples.chunks_exact(self.format.channels.into()) {
            let next = [
                input[0] as f32 / scale,
                input[input.len() - 1] as f32 / scale,
            ];
            if let Some([l, r]) = self.last {
                while self.phase <= self.output_rate {
                    let t = self.phase as f32 / self.output_rate as f32;
                    emit([l + (next[0] - l) * t, r + (next[1] - r) * t])?;
                    self.phase += step;
                }
                self.phase -= self.output_rate;
            } else {
                emit(next)?;
                self.phase = step;
            }
            self.last = Some(next);
        }
        Ok(())
    }

    fn finish(&self, mut emit: impl FnMut(Frame) -> Result<()>) -> Result<()> {
        if let Some(last) = self.last {
            let mut phase = self.phase;
            while phase < self.output_rate {
                emit(last)?;
                phase += u64::from(self.format.rate);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_conversion_interpolates_across_writes_and_holds_last_frame() {
        let mut converter = Converter::new(
            Pcm {
                bits: 16,
                channels: 1,
                rate: 24_000,
            },
            48_000,
        );
        let mut frames = Vec::new();
        let mut emit = |f| {
            frames.push(f);
            Ok(())
        };
        converter.convert(&[-32768], &mut emit).unwrap();
        converter.convert(&[0, 16384], &mut emit).unwrap();
        converter.finish(emit).unwrap();
        assert_eq!(frames, [-1., -0.5, 0., 0.25, 0.5, 0.5].map(|m| [m, m]));
    }

    #[test]
    fn rate_conversion_has_no_cumulative_drift() {
        let mut converter = Converter::new(
            Pcm {
                bits: 24,
                channels: 2,
                rate: 48_000,
            },
            44_100,
        );
        let mut count = 0;
        let mut emit = |f| {
            assert_eq!(f, [-1.0, 8388607. / 8388608.]);
            count += 1;
            Ok(())
        };
        converter
            .convert(&[-8388608, 8388607].repeat(48_000), &mut emit)
            .unwrap();
        converter.finish(emit).unwrap();
        assert_eq!(count, 44_100);
    }

    #[test]
    fn cancellation_breaks_backpressure() {
        let queue = Queue::new();
        while queue.frames.push(Some([0.; 2])).is_ok() {}
        let err = queue.send(None, &AtomicBool::new(true)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Interrupted);
    }

    #[test]
    fn callback_distinguishes_underrun_and_end_marker() {
        let queue = Queue::new();
        let stop = AtomicBool::new(false);
        let mut out = [1i16; 4];
        queue.send(Some([-1., 0.5]), &stop).unwrap();
        assert_eq!(queue.fill(&mut out, 2), None);
        assert_eq!(out, [i16::MIN, 16384, 0, 0]);
        assert!(queue.started.load(Ordering::Relaxed));
        queue.send(Some([-1., 0.5]), &stop).unwrap();
        queue.send(None, &stop).unwrap();
        assert_eq!(queue.fill(&mut out, 1), Some(1));
        assert_eq!(out, [-8192, 0, 0, 0]);
    }
}
