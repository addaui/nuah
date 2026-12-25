// SPDX-License-Identifier: Apache-2.0
//! The `net` Port's Adapter for the public web ([ADR 0040], rules from [ADR 0026]): http and https on the
//! standard ports only, no credentials in the address, and a connection is made only to public addresses,
//! checked on the address actually used, so a redirect or a changed DNS answer is checked when it happens.
//!
//! [ADR 0040]: https://docs.addaui.com/nuah/adr/0040-outbound-operations-run-outside-the-transaction-and-reach-the-network-through-a-net-port/
//! [ADR 0026]: https://docs.addaui.com/nuah/adr/0026-files-follow-the-pages-that-use-them-and-link-previews-are-fetched-by-a-guarded-provider/

use nuah_kernel::*;
use serde_json::json;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use ureq::ResponseExt;

/// An address nothing here may connect to: this machine, the private network, link-local (cloud metadata lives
/// at 169.254.169.254), carrier-grade NAT, multicast, or an IPv4 address dressed as IPv6.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => public_v4(a),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return public_v4(v4);
            }
            let s = a.segments();
            // 6to4 (2002::/16) carries an IPv4 address in bits 16 to 47, and Teredo (2001:0::/32) tunnels to one: either can reach a private host
            if s[0] == 0x2002 {
                return public_v4(Ipv4Addr::new(
                    (s[1] >> 8) as u8,
                    s[1] as u8,
                    (s[2] >> 8) as u8,
                    s[2] as u8,
                ));
            }
            if s[0] == 0x2001 && s[1] == 0 {
                return false;
            }
            !(a.is_unspecified()
                || a.is_loopback()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (s[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || s[0] == 0x2001 && s[1] == 0x0db8 // documentation
                || (s[0] == 0x0064 && s[1] == 0xff9b) // NAT64 can reach v4 private hosts
                || a == Ipv6Addr::LOCALHOST)
        }
    }
}

fn public_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_unspecified()
        || a.is_loopback()
        || a.is_private()
        || a.is_link_local()
        || a.is_multicast()
        || a.is_broadcast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64/10 carrier-grade NAT
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18/15 benchmarking
        || o[0] >= 240)
}

fn refused() -> Error {
    // Always the same answer, so it says nothing about what is inside the network.
    Error::reason(
        Category::Invalid,
        "net.refused",
        "That address cannot be reached",
    )
}

/// The address must be a plain public web address: http or https, no credentials, port 80 or 443.
fn check_url(raw: &str, allow_private: bool) -> Result<url::Url> {
    let u = url::Url::parse(raw.trim()).map_err(|_| refused())?;
    if !matches!(u.scheme(), "http" | "https")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.host_str().is_none()
    {
        return Err(refused());
    }
    if !allow_private {
        if !matches!(u.port_or_known_default(), Some(80) | Some(443)) {
            return Err(refused());
        }
        match u.host() {
            Some(url::Host::Ipv4(a)) if !is_public(IpAddr::V4(a)) => return Err(refused()),
            Some(url::Host::Ipv6(a)) if !is_public(IpAddr::V6(a)) => return Err(refused()),
            Some(url::Host::Domain(d))
                if d == "localhost"
                    || d.ends_with(".localhost")
                    || d.ends_with(".local")
                    || d.ends_with(".internal") =>
            {
                return Err(refused())
            }
            _ => {}
        }
    }
    Ok(u)
}

/// Resolves names like the system does, then keeps only public addresses. The client connects with what this returns.
#[derive(Debug)]
struct PublicOnly {
    inner: ureq::unversioned::resolver::DefaultResolver,
    allow_private: bool,
}

impl ureq::unversioned::resolver::Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> std::result::Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let found = self.inner.resolve(uri, config, timeout)?;
        if self.allow_private {
            return Ok(found);
        }
        if !matches!(
            uri.port_u16().or(match uri.scheme_str() {
                Some("https") => Some(443),
                Some("http") => Some(80),
                _ => None,
            }),
            Some(80) | Some(443)
        ) {
            return Err(ureq::Error::HostNotFound);
        }
        let mut out = self.empty();
        for a in found.iter().filter(|a: &&SocketAddr| is_public(a.ip())) {
            out.push(*a);
        }
        if out.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(out)
        }
    }
}

struct Public {
    allow_private: bool,
}

/// How often one request is sent on.
const REDIRECTS: u32 = 3;
/// What may go along to another server: it says what answer is wanted, and nothing of who asks.
const HARMLESS: [&str; 6] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "cache-control",
    "range",
    "user-agent",
];

fn unavailable() -> Error {
    Error::new(
        Category::Unsupported,
        "net.unavailable",
        "The request could not be completed",
    )
}

/// The request that a redirect asks for, or nothing when the redirect itself is the answer.
fn sent_on(req: &NetRequest, r: &NetResponse) -> Option<NetRequest> {
    if !matches!(r.status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let from = url::Url::parse(&req.url).ok()?;
    let to = from.join(r.header("location")?).ok()?;
    let mut next = NetRequest {
        url: to.to_string(),
        ..req.clone()
    };
    let reads = matches!(req.method.to_uppercase().as_str(), "GET" | "HEAD");
    if to.origin() != from.origin() {
        if !reads || req.body.is_some() {
            return None;
        }
        next.headers
            .retain(|(n, _)| HARMLESS.contains(&n.to_lowercase().as_str()));
    } else if !reads && !matches!(r.status, 307 | 308) {
        next.method = "GET".into();
        next.body = None;
        next.headers
            .retain(|(n, _)| !n.to_lowercase().starts_with("content-"));
    }
    Some(next)
}

impl Net for Public {
    fn name(&self) -> &str {
        "@nuah/net-public"
    }
    fn fetch(&self, req: &NetRequest) -> Result<NetResponse> {
        self.send(req, &mut |_| true, false)
    }
    fn fetch_stream(
        &self,
        req: &NetRequest,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<NetResponse> {
        self.send(req, on_chunk, true)
    }
}

impl Public {
    /// Sends the request. `stream` hands a 2xx body to `on_chunk` as it arrives; otherwise (and for any other status) the
    /// body is read whole, up to `max_bytes` plus one byte so a cut can be told.
    fn send(
        &self,
        req: &NetRequest,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        stream: bool,
    ) -> Result<NetResponse> {
        let started = std::time::Instant::now();
        let mut req = req.clone();
        let whole = req.timeout_ms;
        for left in (0..=REDIRECTS).rev() {
            let r = self.send_once(&req, on_chunk, stream)?;
            let next = match req.follow && left > 0 {
                true => sent_on(&req, &r),
                false => None,
            };
            let Some(next) = next else { return Ok(r) };
            req = next;
            req.timeout_ms = whole.saturating_sub(started.elapsed().as_millis() as u64);
            if req.timeout_ms == 0 {
                return Err(unavailable());
            }
        }
        Err(unavailable())
    }

    fn send_once(
        &self,
        req: &NetRequest,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
        stream: bool,
    ) -> Result<NetResponse> {
        let url = check_url(&req.url, self.allow_private)?;
        let config = ureq::config::Config::builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_millis(req.timeout_ms.max(1))))
            .http_status_as_error(false)
            .user_agent("Mozilla/5.0 (compatible; Nuah/0.8)")
            .build();
        let resolver = PublicOnly {
            inner: Default::default(),
            allow_private: self.allow_private,
        };
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            resolver,
        );
        let method = ureq::http::Method::from_bytes(req.method.to_uppercase().as_bytes())
            .map_err(|_| Error::invalid("method", "is not an HTTP method"))?;
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(url.as_str());
        for (n, v) in &req.headers {
            builder = builder.header(n.as_str(), v.as_str());
        }
        let request = builder
            .body(req.body.clone().unwrap_or_default())
            .map_err(|e| Error::invalid("request", &e.to_string()))?;
        let resp = agent.run(request).map_err(|_| unavailable())?;
        let status = resp.status().as_u16();
        let final_url = resp.get_uri().to_string();
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (n.as_str().to_lowercase(), v.to_string()))
            })
            .collect();
        let mut reader = resp
            .into_body()
            .into_reader()
            .take(req.max_bytes as u64 + 1);
        let mut body = vec![];
        let mut truncated = false;
        if stream && (200..300).contains(&status) {
            let (mut buf, mut sent) = ([0u8; 4096], 0usize);
            loop {
                let n = reader.read(&mut buf).map_err(|_| unavailable())?;
                if n == 0 {
                    break;
                }
                let room = req.max_bytes.saturating_sub(sent).min(n);
                if room < n {
                    truncated = true;
                }
                if room > 0 && !on_chunk(&buf[..room]) {
                    break;
                }
                sent += room;
                if truncated {
                    break;
                }
            }
        } else {
            reader.read_to_end(&mut body).map_err(|_| unavailable())?;
            truncated = body.len() > req.max_bytes;
            body.truncate(req.max_bytes);
        }
        Ok(NetResponse {
            status,
            url: final_url,
            headers,
            body,
            truncated,
        })
    }
}

/// `net-public`. `allow_private` exists for tests that talk to a server on this machine; it is not a setting.
#[derive(Default)]
pub struct NetPublic {
    pub allow_private: bool,
}

impl Plugin for NetPublic {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@nuah/net-public", "version": "0.1.0", "name": "Safe fetching",
            "description": "A safe way for plugins to fetch from the internet: http and https to public addresses only, no private network, no credentials in the address, standard ports, at most 3 redirects, and nothing secret goes along to another server. It protects only the plugins that use it. It cannot stop a plugin from reaching the internet some other way",
            "fills": "net"
        }))
        .unwrap()
    }
    fn fill(&self, _s: &serde_json::Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Net(Arc::new(Public {
            allow_private: self.allow_private,
        }))))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tunnelled_ipv6_addresses_that_reach_private_hosts_are_refused() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(!is_public(ip("2002:c0a8:0101::1")), "6to4 of 192.168.1.1");
        assert!(!is_public(ip("2002:7f00:0001::1")), "6to4 of 127.0.0.1");
        assert!(
            is_public(ip("2002:0808:0808::1")),
            "6to4 of 8.8.8.8 is a public host"
        );
        assert!(
            !is_public(ip("2001:0:4136:e378:8000:63bf:3fff:fdd2")),
            "Teredo"
        );
        assert!(is_public(ip("2606:4700:4700::1111")));
    }

    use super::*;

    #[test]
    fn private_and_special_addresses_are_refused() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad} must be refused");
        }
        for good in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "172.32.0.1",
            "2606:4700:4700::1111",
        ] {
            assert!(is_public(good.parse().unwrap()), "{good} is public");
        }
    }

    #[test]
    fn only_plain_public_web_addresses_pass() {
        assert!(check_url("https://example.com/a?b=1", false).is_ok());
        assert!(check_url("http://example.com:80/", false).is_ok());
        for bad in [
            "ftp://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://user:pw@example.com",
            "https://user@example.com",
            "http://example.com:8080/",
            "http://127.0.0.1/",
            "http://[::1]/",
            "http://localhost/",
            "http://a.localhost/",
            "http://169.254.169.254/latest/meta-data",
            "http://printer.local/",
            "nonsense",
            "",
            "https://",
        ] {
            assert!(check_url(bad, false).is_err(), "{bad} must be refused");
        }
        assert!(
            check_url("http://127.0.0.1:8080/", true).is_ok(),
            "tests may reach a local server"
        );
    }

    #[test]
    fn the_client_itself_refuses_a_private_address_even_when_the_address_check_is_bypassed() {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let mut b = [0u8; 512];
                let _ = s.read(&mut b);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        // the resolver is the second line of defence, the one a redirect meets: test it without the first
        let agent = |allow| {
            let config = ureq::config::Config::builder().proxy(None).build();
            ureq::Agent::with_parts(
                config,
                ureq::unversioned::transport::DefaultConnector::new(),
                PublicOnly {
                    inner: Default::default(),
                    allow_private: allow,
                },
            )
        };
        assert!(
            agent(false).get(&url).call().is_err(),
            "the resolver filters loopback"
        );
        assert!(agent(true).get(&url).call().is_ok());
        let r = Public {
            allow_private: true,
        }
        .fetch(&NetRequest::get(&url))
        .unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, b"ok".as_slice()));
        let cut = Public {
            allow_private: true,
        }
        .fetch(&NetRequest {
            max_bytes: 1,
            ..NetRequest::get(&url)
        })
        .unwrap();
        assert!(cut.truncated && cut.body == b"o");
    }

    #[test]
    fn a_streamed_answer_arrives_in_pieces_and_can_be_stopped() {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let mut b = [0u8; 512];
                let _ = s.read(&mut b);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                );
                for piece in ["one ", "two ", "three"] {
                    let _ = s.write_all(format!("{:x}\r\n{piece}\r\n", piece.len()).as_bytes());
                    let _ = s.flush();
                    std::thread::sleep(Duration::from_millis(150));
                }
                let _ = s.write_all(b"0\r\n\r\n");
            }
        });
        let net = Public {
            allow_private: true,
        };
        let url = format!("http://127.0.0.1:{port}/");
        let (mut got, mut at) = (vec![], vec![]);
        let started = std::time::Instant::now();
        let r = net
            .fetch_stream(&NetRequest::get(&url), &mut |c| {
                got.extend_from_slice(c);
                at.push(started.elapsed().as_millis());
                true
            })
            .unwrap();
        assert_eq!(
            (r.status, r.body.len()),
            (200, 0),
            "the body went to the callback"
        );
        assert_eq!(String::from_utf8(got.clone()).unwrap(), "one two three");
        assert!(
            at.len() >= 2 && at.first().unwrap() + 100 < *at.last().unwrap(),
            "pieces arrived over time, not all at the end: {at:?}"
        );
        // stopping from the callback closes the stream early
        let mut n = 0;
        net.fetch_stream(&NetRequest::get(&url), &mut |_| {
            n += 1;
            false
        })
        .unwrap();
        assert_eq!(n, 1);
        // fetch is unchanged
        assert_eq!(
            net.fetch(&NetRequest::get(&url)).unwrap().body,
            b"one two three"
        );
    }

    /// Two servers on this machine: the first answers with `status` and sends on to `to` (nothing: to its own `/there`), and both write
    /// down what they were asked.
    fn two(status: u16, elsewhere: bool) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::Write;
        let asked: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let serve = |answer: Box<dyn Fn(&str) -> String + Send>, who: &'static str| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let asked = asked.clone();
            std::thread::spawn(move || {
                for mut s in l.incoming().flatten() {
                    let mut got = vec![];
                    let mut b = [0u8; 2048];
                    loop {
                        let n = s.read(&mut b).unwrap_or(0);
                        got.extend_from_slice(&b[..n]);
                        let text = String::from_utf8_lossy(&got).to_lowercase();
                        let whole = text.split_once("\r\n\r\n").is_some_and(|(h, body)| {
                            let n = h
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length: "))
                                .map_or(0, |n| n.trim().parse().unwrap());
                            body.len() >= n
                        });
                        if n == 0 || whole {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&got).to_string();
                    let answer = answer(&text);
                    asked.lock().unwrap().push(format!("{who} {text}"));
                    let _ = s.write_all(answer.as_bytes());
                }
            });
            format!("http://127.0.0.1:{port}")
        };
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
        let second = serve(Box::new(move |_| ok.into()), "second");
        let first = serve(
            Box::new(move |t| {
                match t.contains(" /there ") {
                true => ok.into(),
                false => format!(
                    "HTTP/1.1 {status} Moved\r\nLocation: {}/there\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved",
                    if elsewhere { second.as_str() } else { "" }
                ),
            }
            }),
            "first",
        );
        (first, asked)
    }
    const NET: Public = Public {
        allow_private: true,
    };
    fn with_key(url: &str) -> NetRequest {
        NetRequest::get(url)
            .header("X-Api-Key", "made-up-key")
            .header("Accept", "text/plain")
    }

    #[test]
    fn a_key_never_follows_a_redirect_to_another_server() {
        let (url, asked) = two(302, true);
        let r = NET.fetch(&with_key(&url)).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, b"ok".as_slice()));
        let asked = asked.lock().unwrap();
        assert!(asked[0].starts_with("first") && asked[0].contains("made-up-key"));
        assert!(
            asked[1].starts_with("second") && !asked[1].contains("made-up-key"),
            "{}",
            asked[1]
        );
        assert!(
            asked[1].contains("text/plain"),
            "what says nothing of anybody goes along"
        );
    }

    #[test]
    fn on_the_same_server_a_redirect_keeps_the_request() {
        let (url, asked) = two(302, false);
        let r = NET.fetch(&with_key(&url)).unwrap();
        assert_eq!((r.status, r.url), (200, format!("{url}/there")));
        assert!(asked.lock().unwrap()[1].contains("made-up-key"));
    }

    #[test]
    fn a_request_can_say_that_it_is_not_to_be_sent_on() {
        let (url, asked) = two(302, true);
        let r = NET
            .fetch(&NetRequest {
                follow: false,
                ..with_key(&url)
            })
            .unwrap();
        assert_eq!(r.status, 302);
        assert!(r.header("location").unwrap().ends_with("/there"));
        assert_eq!(asked.lock().unwrap().len(), 1, "nobody else was asked");
    }

    #[test]
    fn what_is_sent_stays_with_the_server_it_was_sent_to() {
        for status in [302, 307] {
            let post = |url: &str| NetRequest {
                method: "POST".into(),
                body: Some(b"private words".to_vec()),
                ..with_key(url)
            };
            let (url, asked) = two(status, true);
            assert_eq!(
                NET.fetch(&post(&url)).unwrap().status,
                status,
                "the redirect is the answer"
            );
            assert_eq!(asked.lock().unwrap().len(), 1);
            // on the same server the words go along only where the redirect says so
            let (url, asked) = two(status, false);
            assert_eq!(NET.fetch(&post(&url)).unwrap().status, 200);
            let again = asked.lock().unwrap()[1].clone();
            assert_eq!(
                (again.contains("POST"), again.contains("private words")),
                (status == 307, status == 307),
                "{again}"
            );
        }
    }
}
