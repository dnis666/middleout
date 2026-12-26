use crate::Sizes;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};
use tempfile::NamedTempFile;

struct Spec {
    width: usize,
    height: usize,
    frames: usize,
    ticks: u64,
    audio: Option<Value>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn probe(path: &Path) -> io::Result<Spec> {
    let entries = concat!(
        "stream=codec_type,codec_name,width,height,pix_fmt,sample_aspect_ratio,field_order,",
        "color_range,color_space,color_primaries,color_transfer,chroma_location,r_frame_rate,",
        "avg_frame_rate,time_base,start_pts,duration_ts,nb_frames,channels,channel_layout,",
        "sample_rate,initial_padding:stream_tags=rotate:stream_side_data=side_data_type,",
        "rotation:stream_disposition=attached_pic"
    );
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-protocol_whitelist", "file", "-of", "json"])
        .args(["-show_entries", entries])
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(invalid("ffprobe could not read the input"));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let streams = metadata["streams"]
        .as_array()
        .ok_or_else(|| invalid("no streams"))?;
    let mut video = None;
    let mut audio = None;
    for stream in streams {
        if stream["start_pts"] != 0 {
            return Err(invalid("each track must start at zero"));
        }
        match stream["codec_type"].as_str() {
            Some("video") if video.is_none() => video = Some(stream),
            Some("audio") if audio.is_none() && stream["codec_name"] == "aac" => {
                audio = Some(stream.clone());
            }
            _ => return Err(invalid("expected one video and at most one AAC track")),
        }
    }
    let v = video.ok_or_else(|| invalid("missing video track"))?;
    if v["disposition"]["attached_pic"] != 0
        || v["tags"]["rotate"]
            .as_str()
            .is_some_and(|angle| angle != "0")
        || v["side_data_list"].as_array().is_some_and(|list| {
            list.iter()
                .any(|item| item["side_data_type"] == "Display Matrix")
        })
    {
        return Err(invalid("cover art and display transforms are unsupported"));
    }
    let width = v["width"].as_u64().unwrap_or(0);
    let height = v["height"].as_u64().unwrap_or(0);
    super::validate_dimensions(width, height)?;
    if v["pix_fmt"] != "yuv420p"
        || v["sample_aspect_ratio"] != "1:1"
        || v["field_order"] != "progressive"
        || v["chroma_location"] != "left"
        || v["color_range"] != "tv"
        || v["color_space"] != "bt709"
        || v["color_primaries"] != "bt709"
        || v["color_transfer"] != "bt709"
    {
        return Err(invalid(
            "expected progressive limited-range BT.709 yuv420p, square pixels and left chroma",
        ));
    }
    let timing = || invalid("expected constant 30 fps with explicit frame timing");
    let scale: u64 = v["time_base"]
        .as_str()
        .and_then(|s| s.strip_prefix("1/"))
        .and_then(|s| s.parse().ok())
        .ok_or_else(timing)?;
    let frames: usize = v["nb_frames"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(timing)?;
    let ticks = scale / 30;
    if ticks == 0
        || !scale.is_multiple_of(30)
        || frames == 0
        || v["r_frame_rate"] != "30/1"
        || v["avg_frame_rate"] != "30/1"
        || v["duration_ts"].as_u64().ok_or_else(timing)?
            != ticks.checked_mul(frames as u64).ok_or_else(timing)?
    {
        return Err(timing());
    }
    Ok(Spec {
        width: width as usize,
        height: height as usize,
        frames,
        ticks,
        audio,
    })
}

fn pipe(
    command: &mut Command,
    consume: impl FnOnce(ChildStdout) -> io::Result<()>,
) -> io::Result<()> {
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    let result = consume(child.stdout.take().unwrap());
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "{:?} exited with {status}",
            command.get_program()
        )));
    }
    Ok(())
}

fn validate_frames(path: &Path, spec: &Spec) -> io::Result<i64> {
    let entries = concat!(
        "packet=dts:frame=pts,duration,width,height,pix_fmt,sample_aspect_ratio,interlaced_frame,",
        "repeat_pict,color_range,color_space,color_transfer,color_primaries,",
        "chroma_location:frame_side_data=rotation"
    );
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-select_streams",
            "v:0",
        ])
        .args(["-of", "compact=p=0", "-show_entries", entries])
        .arg(path);
    let mut delay = 0;
    pipe(&mut command, |out| {
        let mut packets = 0;
        let mut count = 0;
        for line in BufReader::new(out).lines() {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            if let Some(ts) = line.strip_prefix("dts=") {
                let error = || invalid("expected one decode timestamp per frame at 30 fps");
                let ts = ts
                    .trim_end_matches('|')
                    .parse::<i64>()
                    .map_err(|_| error())?;
                let scale = i64::try_from(spec.ticks).map_err(|_| error())?;
                if packets == 0 {
                    delay = (ts / scale).checked_neg().ok_or_else(error)?;
                }
                if packets >= spec.frames
                    || delay < 0
                    || ts % scale != 0
                    || ts / scale != packets as i64 - delay
                {
                    return Err(error());
                }
                packets += 1;
                continue;
            }
            let fields: HashMap<_, _> = line
                .split('|')
                .filter_map(|part| part.split_once('='))
                .collect();
            let get = |key| fields.get(key).copied().unwrap_or("");
            let number = |key| get(key).parse::<u64>().ok();
            if count >= spec.frames
                || number("pts") != Some(count as u64 * spec.ticks)
                || number("duration") != Some(spec.ticks)
                || number("width") != Some(spec.width as u64)
                || number("height") != Some(spec.height as u64)
                || get("interlaced_frame") != "0"
                || get("repeat_pict") != "0"
                || fields.contains_key("rotation")
                || get("pix_fmt") != "yuv420p"
                || get("sample_aspect_ratio") != "1:1"
                || get("color_range") != "tv"
                || get("chroma_location") != "left"
                || get("color_space") != "bt709"
                || get("color_transfer") != "bt709"
                || get("color_primaries") != "bt709"
            {
                return Err(invalid(&format!(
                    "unsupported timing or format at video frame {count}"
                )));
            }
            count += 1;
        }
        if count != spec.frames || packets != spec.frames {
            return Err(invalid("decoded frame count mismatch"));
        }
        Ok(())
    })?;
    Ok(delay)
}

fn encode(source: &Path, avc: &mut NamedTempFile, spec: &Spec, motion: bool) -> io::Result<()> {
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-hwaccel",
            "none",
            "-noautorotate",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "+yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ]);
    pipe(&mut command, |out| {
        let mut writer = BufWriter::with_capacity(256 * 1024, avc);
        super::encode_stream(
            out,
            &mut writer,
            spec.width,
            spec.height,
            spec.frames,
            motion,
        )?;
        writer.flush()
    })
}

fn mux(source: &Path, avc: &Path, staging: &Path, spec: &Spec, delay: i64) -> io::Result<()> {
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-y",
            "-framerate",
            "30",
            "-f",
            "h264",
            "-i",
        ])
        .arg(avc)
        .args(["-protocol_whitelist", "file", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-map_metadata",
            "1",
            "-map_metadata:s:v:0",
            "1:s:v:0",
        ]);
    let timescale = if let Some(audio) = &spec.audio {
        command.args(["-map", "1:a:0", "-map_metadata:s:a:0", "1:s:a:0"]);
        let rate: u32 = audio["sample_rate"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| invalid("missing AAC sample rate"))?;
        if rate.is_multiple_of(30) {
            rate
        } else {
            rate.checked_mul(30)
                .ok_or_else(|| invalid("invalid sample rate"))?
        }
    } else {
        30
    };
    let status = command
        .args([
            "-metadata:s:v:0",
            "encoder=MiddleOut",
            "-c",
            "copy",
            "-bsf:v",
            &format!("setts=pts=N/(30*TB):dts=(N-{delay})/(30*TB):duration=1/(30*TB)"),
            "-video_track_timescale",
            "30",
            "-movie_timescale",
        ])
        .arg(timescale.to_string())
        .args([
            "-movflags",
            "+faststart+write_colr",
            "-use_editlist",
            "1",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "mov",
        ])
        .arg(staging)
        .status()?;
    if !status.success() {
        return Err(io::Error::other("ffmpeg failed to mux the MOV"));
    }
    Ok(())
}

pub fn run(input: &Path, output: &Path, motion: bool) -> io::Result<()> {
    if !output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mov"))
    {
        return Err(invalid("export requires a .mov output"));
    }
    if output.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "choose a new output path",
        ));
    }
    let source = input.canonicalize()?;
    let original = source.metadata()?;
    if !original.is_file() {
        return Err(invalid("expected a regular input file"));
    }
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let spec = probe(&source)?;
    let delay = validate_frames(&source, &spec)?;
    let mut avc = NamedTempFile::new_in(&dir)?;
    encode(&source, &mut avc, &spec, motion)?;
    let staged = NamedTempFile::new_in(&dir)?;
    mux(&source, avc.path(), staged.path(), &spec, delay)?;
    drop(avc);
    let result = probe(staged.path())?;
    if (spec.width, spec.height, spec.frames, &spec.audio)
        != (result.width, result.height, result.frames, &result.audio)
    {
        return Err(invalid(
            "mux changed video geometry, frame count or AAC timing",
        ));
    }
    if validate_frames(staged.path(), &result)? != delay {
        return Err(invalid("mux changed video decode timestamps"));
    }
    let after = source.metadata()?;
    if original.len() != after.len() || original.modified()? != after.modified()? {
        return Err(invalid("input changed during export"));
    }
    staged.as_file().sync_all()?;
    let sizes = Sizes {
        original: original.len(),
        archive: staged.as_file().metadata()?.len(),
    };
    staged.persist_noclobber(output).map_err(|e| e.error)?;
    println!(
        "Original {} bytes, MOV {} bytes ({})",
        sizes.original,
        sizes.archive,
        sizes.change()
    );
    Ok(())
}
