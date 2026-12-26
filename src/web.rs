use crate::video::Video;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

pub fn serve(path: &Path, open: bool) -> io::Result<()> {
    let file = File::open(path)?;
    let archive_size = file.metadata()?.len();
    let video = Video::open(file)?;
    eprintln!(
        "Index loaded from {} of {archive_size} archive bytes",
        video.bytes_read
    );
    let spec = video.spec;
    let info = format!(
        r#"{{"width":{},"height":{},"frames":{},"fps":{}}}"#,
        spec.width, spec.height, spec.frames, spec.fps
    );
    let video = Mutex::new(video);
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let host = listener.local_addr()?.to_string();
    let url = format!("http://{host}/");
    println!("{url}");
    io::stdout().flush()?;
    if open {
        thread::spawn(move || {
            #[cfg(target_os = "macos")]
            let mut command = Command::new("open");
            #[cfg(target_os = "windows")]
            let mut command = {
                let mut cmd = Command::new("rundll32.exe");
                cmd.arg("url.dll,FileProtocolHandler");
                cmd
            };
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let mut command = Command::new("xdg-open");
            if !command.arg(&url).status().is_ok_and(|s| s.success()) {
                eprintln!("Unable to launch the default browser. Open {url} manually.");
            }
        });
    }

    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for socket in listener.incoming() {
                    match socket {
                        Ok(stream) => {
                            let _ = respond(stream, &host, &info, &video);
                        }
                        Err(error) => {
                            eprintln!("Accept failed: {error}");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            });
        }
    });
    Ok(())
}

fn route<'a>(request: &'a str, host: &str) -> Result<&'a str, &'static str> {
    let mut lines = request.split("\r\n");
    let bad = "400 Bad Request";
    let denied = "403 Forbidden";
    let get = lines
        .next()
        .ok_or(bad)?
        .strip_prefix("GET ")
        .ok_or("405 Method Not Allowed")?;
    let path = get
        .strip_suffix(" HTTP/1.1")
        .or_else(|| get.strip_suffix(" HTTP/1.0"))
        .ok_or(bad)?;
    let mut valid_host = false;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (key, value) = line.split_once(':').ok_or(bad)?;
        if key.is_empty() || key.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(bad);
        }
        let value = value.trim();
        if key.eq_ignore_ascii_case("Host") {
            if valid_host || value != host {
                return Err(denied);
            }
            valid_host = true;
        } else if key.eq_ignore_ascii_case("Origin") && value.strip_prefix("http://") != Some(host)
            || key.eq_ignore_ascii_case("Sec-Fetch-Site")
                && !matches!(value, "same-origin" | "none")
        {
            return Err(denied);
        }
    }
    if !valid_host {
        return Err(denied);
    }
    Ok(path)
}

fn send(mut socket: TcpStream, status: &str, mime: &str, data: &[u8]) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\
        Cache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\
        Cross-Origin-Resource-Policy: same-origin\r\n\
        Content-Security-Policy: default-src 'none'; connect-src 'self'; style-src 'unsafe-inline'; \
        script-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\n\r\n",
        data.len()
    );
    socket.write_all(header.as_bytes())?;
    socket.write_all(data)
}

fn respond(
    mut socket: TcpStream,
    host: &str,
    info: &str,
    video: &Mutex<Video<File>>,
) -> io::Result<()> {
    let timeout = Duration::from_secs(3);
    socket.set_read_timeout(Some(timeout))?;
    socket.set_write_timeout(Some(timeout))?;
    let start = Instant::now();
    let mut header = [0; 8192];
    let mut used = 0;
    loop {
        let count = socket.read(&mut header[used..])?;
        if count == 0 || start.elapsed() > timeout {
            return Ok(());
        }
        let scan = used.saturating_sub(3);
        used += count;
        if header[scan..used].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if used == header.len() {
            return send(
                socket,
                "431 Request Header Fields Too Large",
                "text/plain",
                &[],
            );
        }
    }
    let request = std::str::from_utf8(&header[..used]).unwrap_or_default();
    let path = match route(request, host) {
        Ok(path) => path,
        Err(status) => return send(socket, status, "text/plain", &[]),
    };
    match path {
        "/" => send(
            socket,
            "200 OK",
            "text/html; charset=utf-8",
            include_str!("player.html").as_bytes(),
        ),
        "/info" => send(socket, "200 OK", "application/json", info.as_bytes()),
        _ => {
            let missing = "404 Not Found";
            let Some(index) = path
                .strip_prefix("/frame/")
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
            else {
                return send(socket, missing, "text/plain", &[]);
            };
            let mut decoder = video
                .lock()
                .map_err(|_| io::Error::other("video decoder unavailable"))?;
            if index >= decoder.spec.frames {
                drop(decoder);
                return send(socket, missing, "text/plain", &[]);
            }
            let frame = decoder.frame(index).map(<[u8]>::to_vec);
            if index == 0 && frame.is_ok() {
                eprintln!(
                    "Pair 0 ready, cumulative archive bytes read {}",
                    decoder.bytes_read
                );
            }
            drop(decoder);
            match frame {
                Ok(data) => send(socket, "200 OK", "application/octet-stream", &data),
                Err(error) => {
                    eprintln!("Cannot decode frame {index}: {error}");
                    send(socket, "500 Internal Server Error", "text/plain", &[])
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_to_local_get_requests() {
        let host = "127.0.0.1:9999";
        let check = |method: &str, fields: &str| {
            let request = format!("{method} /frame/1 HTTP/1.1\r\n{fields}\r\n\r\n");
            route(&request, host) == Ok("/frame/1")
        };
        let local = format!("Host: {host}");
        assert!(check("GET", &local));
        assert!(check(
            "GET",
            &format!("{local}\r\norigin: http://{host}\r\nSec-Fetch-Site: same-origin")
        ));
        assert!(!check("POST", &local));
        assert!(!check("GET", "Host: foreign.test"));
        assert!(!check("GET", &format!("{local}\r\nHost: {host}")));
        assert!(!check("GET", &format!("{local}\r\nOrigin: null")));
        assert!(!check(
            "GET",
            &format!("{local}\r\nSec-Fetch-Site: cross-site")
        ));
    }
}
