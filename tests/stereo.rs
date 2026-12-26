use std::fs;
use std::process::{Command, Output};
use tempfile::tempdir;

fn cli(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_middleout"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn video_cli_round_trips_and_rejects_incomplete_pairs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let mut source: Vec<u8> = (0..83 * 49 * 6 * 13)
        .map(|i| ((i * 11 + i / 37) % 251) as u8)
        .collect();
    fs::write(dir.join("views"), &source).unwrap();
    let result = cli(dir, &["trial", "views", "--stereo", "83x49@10"]);
    assert!(result.status.success());
    assert!(String::from_utf8(result.stdout)
        .unwrap()
        .contains("spatial+cross"));
    for (index, flags) in [vec![], vec!["--temporal", "--cross"]].iter().enumerate() {
        let name = format!("pair-{index}.mo");
        let target = format!("restored-{index}");
        let mut args = vec!["pack", "views", "-o", &name, "--stereo", "83x49@10"];
        args.extend(flags);
        assert!(cli(dir, &args).status.success());
        assert_eq!(&fs::read(dir.join(&name)).unwrap()[..8], b"MOUT\x04RGB");
        let result = cli(dir, &["inspect", &name]);
        assert!(result.status.success());
        assert!(String::from_utf8(result.stdout)
            .unwrap()
            .contains("83x49 per view, 10 fps, 13 pairs"));
        assert!(cli(dir, &["unpack", &name, "-o", &target]).status.success());
        assert_eq!(fs::read(dir.join(&target)).unwrap(), source);
        assert!(!cli(dir, &args).status.success());
    }
    source.pop();
    fs::write(dir.join("views"), source).unwrap();
    for flags in [
        vec!["--stereo", "83x49@10"],
        vec!["--stereo", "83x49@0"],
        vec!["--cross"],
        vec!["--temporal"],
        vec!["--open"],
        vec!["--generic", "--stereo", "83x49@10"],
    ] {
        let mut args = vec!["pack", "views", "-o", "invalid"];
        args.extend(flags);
        assert!(!cli(dir, &args).status.success());
        assert!(!dir.join("invalid").exists());
    }
    assert!(!cli(dir, &["web", "views"]).status.success());
}

#[test]
fn earlier_stereo_archive_restores() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let bytes = STANDARD.decode("TU9VVANSR0ICAAAAAgAAAAoAAAABAAAAAQAAAAAAAAA0AAAAAAAAAF4AAAAAAAAAyRlT8wAMAAAAgcqhqAABAgMEBQYHCAkKCwAMAAAAIcChXwwNDg8QERITFBUWFw==").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("v3.mo");
    let restored = temp.path().join("output");
    fs::write(&archive, bytes).unwrap();
    let spec = middleout::video_info(&archive).unwrap().unwrap();
    assert_eq!(
        (spec.width, spec.height, spec.fps, spec.frames),
        (2, 2, 10, 1)
    );
    middleout::unpack(&archive, &restored).unwrap();
    assert_eq!(fs::read(restored).unwrap(), (0..24).collect::<Vec<u8>>());
}
