use middleout::{
    export_mov, inspect, pack, pack_stereo, play, serve, trial, unpack, video_info, Sizes,
    StereoOptions,
};
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

const USAGE: &str = "Usage:
  middleout pack INPUT -o ARCHIVE [--generic]
  middleout pack INPUT -o ARCHIVE --stereo WIDTHxHEIGHT@FPS [--temporal] [--cross] [--fast]
  middleout trial INPUT --stereo WIDTHxHEIGHT@FPS
  middleout web ARCHIVE [--open]
  middleout unpack ARCHIVE -o OUTPUT
  middleout export INPUT -o OUTPUT.mov [--middleout on|off]
  middleout play ARCHIVE
  middleout inspect ARCHIVE

Stereo input is raw RGB24, left raster then right raster for each pair.
Use --generic to disable PCM prediction. Outputs must be new files.";

fn report(sizes: Sizes) {
    println!(
        "Original {} bytes, archive {} bytes ({})",
        sizes.original,
        sizes.archive,
        sizes.change()
    );
}

fn run() -> io::Result<()> {
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    let mut args = env::args_os().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let mut motion = None;
    let mut generic = false;
    let mut geometry = None;
    let mut options = StereoOptions::default();
    let mut open = false;
    let mut input = None;
    let mut output = None;
    while let Some(arg) = args.next() {
        if arg == "--middleout" && command == "export" && motion.is_none() {
            motion = Some(
                match args.next().and_then(|s| s.into_string().ok()).as_deref() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err(usage()),
                },
            );
        } else if arg == "--generic" && command == "pack" && !generic {
            generic = true;
        } else if arg == "--stereo"
            && (command == "pack" || command == "trial")
            && geometry.is_none()
        {
            let value = args.next().ok_or_else(usage)?;
            let (dimensions, rate) = value
                .to_str()
                .and_then(|s| s.split_once('@'))
                .ok_or_else(usage)?;
            let (width, height) = dimensions.split_once('x').ok_or_else(usage)?;
            geometry = Some((
                width.parse().map_err(|_| usage())?,
                height.parse().map_err(|_| usage())?,
                rate.parse().map_err(|_| usage())?,
            ));
        } else if arg == "--temporal" && command == "pack" && !options.temporal {
            options.temporal = true;
        } else if arg == "--cross" && command == "pack" && !options.cross {
            options.cross = true;
        } else if arg == "--fast" && command == "pack" && !options.fast {
            options.fast = true;
        } else if arg == "--open" && command == "web" && !open {
            open = true;
        } else if arg == "-o" && output.is_none() {
            output = Some(PathBuf::from(args.next().ok_or_else(usage)?));
        } else if input.is_none() && !arg.as_encoded_bytes().starts_with(b"-") {
            input = Some(PathBuf::from(arg));
        } else {
            return Err(usage());
        }
    }
    let input = input.ok_or_else(usage)?;
    if (generic && geometry.is_some())
        || ((options.temporal || options.cross || options.fast) && geometry.is_none())
    {
        return Err(usage());
    }
    match (command.to_str(), output) {
        (Some("pack"), Some(path)) => report(if let Some(spec) = geometry {
            pack_stereo(&input, &path, spec, options)?
        } else {
            pack(&input, &path, generic)?
        }),
        (Some("trial"), None) => return trial(&input, geometry.ok_or_else(usage)?),
        (Some("web"), None) => return serve(&input, open),
        (Some("export"), Some(path)) => return export_mov(&input, &path, motion.unwrap_or(true)),
        (Some("unpack"), Some(path)) => report(unpack(&input, &path)?),
        (Some("play"), None) => return play(&input, &AtomicBool::new(false)),
        (Some("inspect"), None) => {
            let (sizes, pcm) = inspect(&input)?;
            report(sizes);
            if let Some(video) = video_info(&input)? {
                println!(
                    "Stereo RGB24 {}x{} per view, {} fps, {} pairs",
                    video.width, video.height, video.fps, video.frames
                );
            }
            if let Some(pcm) = pcm {
                println!(
                    "PCM {} Hz, {} channels, {} bits",
                    pcm.rate, pcm.channels, pcm.bits
                );
            }
        }
        _ => return Err(usage()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("middleout: {error}");
            ExitCode::FAILURE
        }
    }
}
