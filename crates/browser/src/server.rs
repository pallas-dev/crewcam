//! The web server: one page and its stream, for this PC only.

use crate::{Stream, packet};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::Duration;

/// Where the page is. Fixed, since broadcasting programs remember the
/// address; the next few are for a second copy of crewcam.
pub const PORT: u16 = 18520;
const PORTS: u16 = 10;

const PAGE: &str = include_str!("page.html");
/// A sign of life while there is nothing to send, which also finds out that
/// a page was closed.
const QUIET: Duration = Duration::from_secs(1);
const CONNECTIONS: usize = 32;

/// Starts serving `stream` and returns the port, or `None` if they are all
/// taken.
pub fn serve(stream: Arc<Stream>) -> Option<u16> {
    let listener =
        (PORT..PORT + PORTS).find_map(|p| TcpListener::bind((Ipv4Addr::LOCALHOST, p)).ok())?;
    let port = listener.local_addr().ok()?.port();
    thread::Builder::new()
        .name("browser-server".into())
        .spawn(move || {
            let open = Arc::new(AtomicUsize::new(0));
            for client in listener.incoming().flatten() {
                if open.fetch_add(1, Ordering::Relaxed) >= CONNECTIONS {
                    open.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let (stream, mine) = (stream.clone(), open.clone());
                let started =
                    thread::Builder::new()
                        .name("browser-client".into())
                        .spawn(move || {
                            let _ = answer(client, port, &stream);
                            mine.fetch_sub(1, Ordering::Relaxed);
                        });
                if started.is_err() {
                    open.fetch_sub(1, Ordering::Relaxed);
                }
            }
        })
        .ok()?;
    Some(port)
}

#[derive(Debug, PartialEq)]
enum Request {
    Page,
    Stream,
    Missing,
    /// Not meant for this server.
    Refused,
}

/// Reads a request. Other websites must not get at the stream: a page whose
/// name was pointed at this PC still sends its own name as the host.
fn parse(head: &str, port: u16) -> Request {
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let host = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("host"))
        .map_or("", |(_, v)| v.trim());
    if method != "GET"
        || ![format!("127.0.0.1:{port}"), format!("localhost:{port}")]
            .contains(&host.to_ascii_lowercase())
    {
        return Request::Refused;
    }
    match path.split('?').next() {
        Some("/") => Request::Page,
        Some("/stream") => Request::Stream,
        _ => Request::Missing,
    }
}

fn answer(mut client: TcpStream, port: u16, stream: &Stream) -> io::Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.set_write_timeout(Some(Duration::from_secs(5)))?;
    client.set_nodelay(true)?;
    let mut head = Vec::new();
    let mut part = [0; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = client.read(&mut part)?;
        if n == 0 || head.len() > 16_384 {
            return Ok(());
        }
        head.extend(&part[..n]);
    }
    let whole = |status: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nCache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    match parse(&String::from_utf8_lossy(&head), port) {
        Request::Page => client.write_all(whole("200 OK", PAGE).as_bytes()),
        Request::Missing => client.write_all(whole("404 Not Found", "").as_bytes()),
        Request::Refused => client.write_all(whole("403 Forbidden", "").as_bytes()),
        Request::Stream => {
            client.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                  Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
                  Cross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n",
            )?;
            let packets = stream.join();
            let alive = packet(0, (0, 0), &[]);
            client.write_all(&alive)?;
            loop {
                match packets.recv_timeout(QUIET) {
                    Ok(p) => client.write_all(&p)?,
                    Err(RecvTimeoutError::Timeout) => client.write_all(&alive)?,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_pc_by_its_own_name_gets_in() {
        let ask = |path: &str, host: &str| {
            parse(
                &format!("GET {path} HTTP/1.1\r\nAccept: */*\r\nhOst: {host}\r\n\r\n"),
                18520,
            )
        };
        assert_eq!(ask("/", "127.0.0.1:18520"), Request::Page);
        assert_eq!(ask("/?a=1", "localhost:18520"), Request::Page);
        assert_eq!(ask("/stream", "127.0.0.1:18520"), Request::Stream);
        assert_eq!(ask("/favicon.ico", "127.0.0.1:18520"), Request::Missing);
        assert_eq!(ask("/stream", "example.com:18520"), Request::Refused);
        assert_eq!(parse("POST / HTTP/1.1\r\n\r\n", 18520), Request::Refused);
    }
}
