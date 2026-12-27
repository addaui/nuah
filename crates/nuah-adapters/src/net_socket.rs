// SPDX-License-Identifier: Apache-2.0
//! Sockets of the `net` Port's public Adapter: the same addresses as a fetch, and nothing else. The name is looked up once and the line is
//! made to an address that passed, so an answer that changes in between cannot lead inside.

use crate::net::{check_url, is_public, refused, unavailable};
use nuah_kernel::*;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{HandshakeError, Message, WebSocket};

/// A message that cannot be handed over for this long ends the line.
const SEND: Duration = Duration::from_secs(20);

enum Line {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}
impl Line {
    fn tcp(&self) -> &TcpStream {
        match self {
            Line::Plain(s) => s,
            Line::Tls(s) => &s.sock,
        }
    }
}
impl Read for Line {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Line::Plain(s) => s.read(b),
            Line::Tls(s) => s.read(b),
        }
    }
}
impl Write for Line {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Line::Plain(s) => s.write(b),
            Line::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Line::Plain(s) => s.flush(),
            Line::Tls(s) => s.flush(),
        }
    }
}

struct Socket {
    ws: WebSocket<Line>,
    closed: Option<(u16, String)>,
}

fn connect(host: &str, port: u16, allow_private: bool, until: Instant) -> Result<TcpStream> {
    let found = (host, port).to_socket_addrs().map_err(|_| unavailable())?;
    for a in found.filter(|a| allow_private || is_public(a.ip())) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Ok(s) = TcpStream::connect_timeout(&a, left) {
            return Ok(s);
        }
    }
    Err(unavailable())
}

pub(crate) fn open(req: &NetRequest, allow_private: bool) -> Result<NetOpened> {
    let until = Instant::now() + Duration::from_millis(req.timeout_ms.max(1));
    // the rules are those of the web address it stands for
    let web = match req.url.trim().split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("wss") => format!("https://{rest}"),
        Some((s, rest)) if s.eq_ignore_ascii_case("ws") => format!("http://{rest}"),
        _ => return Err(refused()),
    };
    let url = check_url(&web, allow_private)?;
    let host = url.host_str().ok_or_else(refused)?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_known_default().ok_or_else(refused)?;
    let tcp = connect(bare, port, allow_private, until)?;
    let left = until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    let set = |t: Duration| {
        tcp.set_read_timeout(Some(t))
            .and_then(|_| tcp.set_write_timeout(Some(t)))
    };
    // small pieces of sound must not wait for each other
    tcp.set_nodelay(true)
        .and_then(|_| set(left))
        .map_err(|_| unavailable())?;
    let line = match url.scheme() {
        "https" => {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|_| unavailable())?
            .with_root_certificates(roots)
            .with_no_client_auth();
            let name =
                rustls::pki_types::ServerName::try_from(bare.to_string()).map_err(|_| refused())?;
            let conn =
                rustls::ClientConnection::new(Arc::new(config), name).map_err(|_| unavailable())?;
            Line::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
        }
        _ => Line::Plain(tcp),
    };
    let at = format!(
        "{}{}",
        if url.scheme() == "https" { "wss" } else { "ws" },
        &url.as_str()[url.scheme().len()..]
    );
    let mut ask = tungstenite::client::IntoClientRequest::into_client_request(at.as_str())
        .map_err(|_| refused())?;
    for (n, v) in &req.headers {
        let name = tungstenite::http::HeaderName::from_bytes(n.as_bytes())
            .map_err(|_| Error::invalid("headers", "holds a name that is not a header"))?;
        let value = tungstenite::http::HeaderValue::from_str(v)
            .map_err(|_| Error::invalid("headers", "holds a value that is not a header"))?;
        ask.headers_mut().insert(name, value);
    }
    let most = req.max_bytes;
    let config = WebSocketConfig::default()
        .max_message_size(Some(most))
        .max_frame_size(Some(most));
    match tungstenite::client::client_with_config(ask, line, Some(config)) {
        Ok((ws, _)) => {
            ws.get_ref()
                .tcp()
                .set_write_timeout(Some(SEND))
                .map_err(|_| unavailable())?;
            Ok(NetOpened::Open(Box::new(Socket { ws, closed: None })))
        }
        Err(HandshakeError::Failure(tungstenite::Error::Http(r))) => {
            let mut body = r.body().clone().unwrap_or_default();
            let truncated = body.len() > most;
            body.truncate(most);
            let headers = r
                .headers()
                .iter()
                .filter_map(|(n, v)| {
                    v.to_str()
                        .ok()
                        .map(|v| (n.as_str().to_lowercase(), v.to_string()))
                })
                .collect();
            Ok(NetOpened::Refused(NetResponse {
                status: r.status().as_u16(),
                url: req.url.clone(),
                headers,
                body,
                truncated,
            }))
        }
        Err(_) => Err(unavailable()),
    }
}

/// The time given to a read was over, and nothing was lost by it.
fn waited(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

impl NetSocket for Socket {
    fn send(&mut self, frame: NetFrame) -> Result<()> {
        if self.closed.is_some() {
            return Err(unavailable());
        }
        self.ws
            .send(match frame {
                NetFrame::Text(t) => Message::text(t),
                NetFrame::Binary(b) => Message::binary(b),
            })
            .map_err(|_| unavailable())
    }
    fn receive(&mut self, wait_ms: u64) -> Result<NetHeard> {
        let until = Instant::now() + Duration::from_millis(wait_ms);
        loop {
            if let Some((code, why)) = &self.closed {
                return Ok(NetHeard::Closed(*code, why.clone()));
            }
            let left = until
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));
            self.ws
                .get_ref()
                .tcp()
                .set_read_timeout(Some(left))
                .map_err(|_| unavailable())?;
            match self.ws.read() {
                Ok(Message::Text(t)) => return Ok(NetHeard::Frame(NetFrame::Text(t.to_string()))),
                Ok(Message::Binary(b)) => return Ok(NetHeard::Frame(NetFrame::Binary(b.to_vec()))),
                Ok(Message::Close(why)) => {
                    // the answer to it goes out with this
                    let _ = self.ws.flush();
                    self.closed = Some(why.map_or((1005, String::new()), |w| {
                        (w.code.into(), w.reason.to_string())
                    }));
                }
                // a ping was answered, or half a message came
                Ok(_) => {}
                Err(e) if waited(&e) => {}
                Err(_) => self.closed = Some((1006, String::new())),
            }
            if self.closed.is_none() && Instant::now() >= until {
                return Ok(NetHeard::Quiet);
            }
        }
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        if self.closed.is_none() {
            let _ = self.ws.close(None);
            let _ = self.ws.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Receiver};

    /// A server for one line: `act` has the line once it is open. Tells the headers it was asked with.
    fn server(
        act: impl FnOnce(WebSocket<TcpStream>) + Send + 'static,
    ) -> (String, Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/live?model=a/b", l.local_addr().unwrap());
        let (tell, told) = channel();
        std::thread::spawn(move || {
            let s = l.accept().unwrap().0;
            #[allow(clippy::result_large_err)]
            let hear = |r: &tungstenite::handshake::server::Request, a| {
                let key = r
                    .headers()
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_string());
                tell.send(format!("{} {}", r.uri(), key.unwrap_or_default()))
                    .unwrap();
                Ok(a)
            };
            act(tungstenite::accept_hdr(s, hear).unwrap());
        });
        (url, told)
    }
    fn line(url: &str) -> Box<dyn NetSocket> {
        match open(
            &NetRequest::get(url).header("Authorization", "Bearer made-up"),
            true,
        )
        .unwrap()
        {
            NetOpened::Open(s) => s,
            NetOpened::Refused(r) => panic!("refused with {}", r.status),
        }
    }
    fn text(s: &str) -> NetHeard {
        NetHeard::Frame(NetFrame::Text(s.into()))
    }

    #[test]
    fn both_sides_speak_when_they_like_and_a_silence_is_told() {
        let (url, told) = server(|mut ws| {
            ws.send(Message::text("first")).unwrap();
            assert_eq!(ws.read().unwrap(), Message::binary(vec![1u8, 2, 3]));
            std::thread::sleep(Duration::from_millis(150));
            ws.send(Message::Ping(vec![9u8].into())).unwrap();
            ws.send(Message::binary(vec![7u8])).unwrap();
            assert_eq!(ws.read().unwrap(), Message::Pong(vec![9u8].into()));
            ws.close(Some(tungstenite::protocol::CloseFrame {
                code: 1008.into(),
                reason: "enough".into(),
            }))
            .unwrap();
            while ws.read().is_ok() {}
        });
        let mut s = line(&url);
        assert_eq!(told.recv().unwrap(), "/live?model=a/b Bearer made-up");
        assert_eq!(s.receive(2000).unwrap(), text("first"));
        s.send(NetFrame::Binary(vec![1, 2, 3])).unwrap();
        let started = Instant::now();
        assert_eq!(s.receive(40).unwrap(), NetHeard::Quiet);
        assert!(
            started.elapsed() < Duration::from_millis(140),
            "it waits no longer than asked"
        );
        assert_eq!(
            s.receive(2000).unwrap(),
            NetHeard::Frame(NetFrame::Binary(vec![7]))
        );
        assert_eq!(
            s.receive(2000).unwrap(),
            NetHeard::Closed(1008, "enough".into())
        );
        assert_eq!(
            s.receive(0).unwrap(),
            NetHeard::Closed(1008, "enough".into()),
            "and it stays closed"
        );
        assert!(s.send(NetFrame::Text("late".into())).is_err());
    }

    #[test]
    fn a_message_that_comes_in_two_halves_is_not_lost_when_the_wait_ends_between_them() {
        let (url, _told) = server(|mut ws| {
            let s = ws.get_mut();
            // a text of five letters, cut after its second
            s.write_all(&[0x81, 5, b'h', b'e']).unwrap();
            std::thread::sleep(Duration::from_millis(120));
            s.write_all(b"llo").unwrap();
            let _ = s.read(&mut [0u8; 64]);
        });
        let mut s = line(&url);
        assert_eq!(s.receive(40).unwrap(), NetHeard::Quiet);
        assert_eq!(s.receive(2000).unwrap(), text("hello"));
    }

    #[test]
    fn dropping_it_closes_the_line_and_a_line_that_breaks_is_told() {
        let (tell, closed) = channel();
        let (url, _told) = server(move |mut ws| tell.send(ws.read().unwrap().is_close()).unwrap());
        drop(line(&url));
        assert!(closed.recv_timeout(Duration::from_secs(5)).unwrap());

        let (url, _told) = server(drop);
        assert_eq!(
            line(&url).receive(2000).unwrap(),
            NetHeard::Closed(1006, String::new())
        );
    }

    #[test]
    fn a_refusal_is_told_and_a_redirect_is_not_followed() {
        for status in ["402 Payment Required", "302 Found"] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("ws://{}/", l.local_addr().unwrap());
            std::thread::spawn(move || {
                let mut s = l.accept().unwrap().0;
                let _ = s.read(&mut [0u8; 2048]);
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nLocation: ws://127.0.0.1:9/\r\nContent-Length: 0\r\n\r\n"
                );
                std::thread::sleep(Duration::from_millis(100));
            });
            match open(&NetRequest::get(&url), true).unwrap() {
                NetOpened::Refused(r) => assert_eq!(
                    (r.status.to_string().as_str(), r.header("location")),
                    (&status[..3], Some("ws://127.0.0.1:9/"))
                ),
                NetOpened::Open(_) => panic!("it is not open"),
            }
        }
    }

    #[test]
    fn a_message_larger_than_allowed_ends_the_line() {
        let (url, _told) = server(|mut ws| {
            let _ = ws.send(Message::text("x".repeat(5000)));
            let _ = ws.read();
        });
        let mut req = NetRequest::get(&url);
        req.max_bytes = 1000;
        let NetOpened::Open(mut s) = open(&req, true).unwrap() else {
            panic!()
        };
        assert_eq!(
            s.receive(2000).unwrap(),
            NetHeard::Closed(1006, String::new())
        );
    }

    #[test]
    fn it_reaches_what_a_fetch_reaches_and_nothing_else() {
        for url in [
            "ws://127.0.0.1/",
            "ws://localhost/",
            "wss://169.254.169.254/",
            "wss://example.com:8443/",
            "wss://me:secret@example.com/",
            "https://example.com/",
            "ws://[::1]/",
            "wss://router.internal/",
            "example.com",
        ] {
            let e = open(&NetRequest::get(url), false)
                .err()
                .unwrap_or_else(|| panic!("{url}"));
            assert_eq!(e.reason.as_deref(), Some("net.refused"), "{url}");
        }
    }

    #[test]
    fn a_server_that_never_answers_is_given_up_in_time() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut req = NetRequest::get(&format!("ws://{}/", l.local_addr().unwrap()));
        req.timeout_ms = 200;
        let started = Instant::now();
        assert!(open(&req, true).is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
