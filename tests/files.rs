use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{write::GzEncoder, Compression};
use std::{fs, io::Write, path::Path, process::Command};
use tempfile::tempdir;

fn cli(dir: &Path, args: &[&str], success: bool) {
    let result = Command::new(env!("CARGO_BIN_EXE_middleout"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(if success { 0 } else { 1 }),
        "{args:?}: {}\n{}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    if !success {
        assert!(!result.stderr.is_empty());
    }
}

fn round_trip(name: &str, bytes: &[u8]) -> Vec<u8> {
    let dir = tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join(name), bytes).unwrap();
    cli(path, &["pack", name, "-o", "archive.mo"], true);
    assert_eq!(fs::read(path.join(name)).unwrap(), bytes);
    fs::remove_file(path.join(name)).unwrap();
    cli(path, &["unpack", "archive.mo", "-o", "restored"], true);
    assert_eq!(fs::read(path.join("restored")).unwrap(), bytes);
    fs::read(path.join("archive.mo")).unwrap()
}

#[test]
fn arbitrary_bytes_and_already_compressed_files() {
    round_trip("empty", &[]);
    round_trip("binary", &(0..=255).collect::<Vec<u8>>());
    let mut seed = 937u32;
    let random: Vec<u8> = (0..32768)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    assert!(round_trip("random.bin", &random).len() > random.len());
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(&random).unwrap();
    round_trip("already.gz", &gzip.finish().unwrap());
}

#[test]
fn stored_fallback_counts_the_payload_length() {
    let tie = round_trip("tie", &[97; 5]);
    let smaller = round_trip("smaller", &[97; 6]);
    assert_eq!(tie[6], 0);
    assert_eq!(smaller[6], 1);
    assert_eq!((tie.len(), smaller.len()), (17, 17));
}

#[test]
fn original_js_v1_archives() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../test/v1-fixtures.json")).unwrap();
    for case in cases {
        let dir = tempdir().unwrap();
        let decode = |key: &str| STANDARD.decode(case[key].as_str().unwrap()).unwrap();
        let mut archive = decode("packed");
        let source = dir.path().join("v1.mo");
        fs::write(&source, &archive).unwrap();
        cli(dir.path(), &["unpack", "v1.mo", "-o", "restored"], true);
        assert_eq!(
            fs::read(dir.path().join("restored")).unwrap(),
            decode("input"),
            "{}",
            case["name"]
        );

        *archive.last_mut().unwrap() ^= 1;
        fs::write(source, archive).unwrap();
        cli(dir.path(), &["unpack", "v1.mo", "-o", "bad"], false);
        assert!(!dir.path().join("bad").exists());
    }
}

#[test]
fn late_corruption_never_publishes_partial_output() {
    let text = "One line of text with café and 日本語.\n".repeat(27000);
    assert!(text.len() > 1024 * 1024);
    let mut archive = round_trip("text.txt", text.as_bytes());
    assert!(archive.len() < text.len());
    *archive.last_mut().unwrap() ^= 1;
    reject(&archive);
    reject(&archive[..archive.len() - 4]);
}

fn reject(archive: &[u8]) {
    let dir = tempdir().unwrap();
    let source = dir.path().join("invalid.mo");
    fs::write(&source, archive).unwrap();
    cli(dir.path(), &["unpack", "invalid.mo", "-o", "out"], false);
    assert_eq!(fs::read(source).unwrap(), archive);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn invalid_framing_and_payloads() {
    let mut raw = round_trip("tiny", &[1, 2, 3]);
    assert_eq!(&raw[..8], b"MOUT\x02\x03\x00\x03");
    for index in [0, 4, 5, 6, 7, 8] {
        raw[index] ^= 128;
        reject(&raw);
        raw[index] ^= 128;
    }
    reject(&raw[..9]);
    raw.push(0);
    reject(&raw);
    reject(b"MOUT\x02\x80\x00\0\0\0\0");
    reject(b"MOUT\x02\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02");
}

#[test]
fn existing_outputs_including_aliases_are_never_overwritten() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("source"), b"keep source").unwrap();
    fs::write(path.join("destination"), b"keep destination").unwrap();
    cli(path, &["pack", "source", "-o", "archive.mo"], true);
    for (command, input, alias) in [
        ("pack", "source", "link"),
        ("unpack", "archive.mo", "link.mo"),
    ] {
        let original = fs::read(path.join(input)).unwrap();
        fs::hard_link(path.join(input), path.join(alias)).unwrap();
        for destination in [input, alias, "destination"] {
            cli(path, &[command, input, "-o", destination], false);
            assert_eq!(fs::read(path.join(input)).unwrap(), original);
            assert_eq!(fs::read(path.join(alias)).unwrap(), original);
            assert_eq!(
                fs::read(path.join("destination")).unwrap(),
                b"keep destination"
            );
        }
    }
}
