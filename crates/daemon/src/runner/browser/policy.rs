//! Where a chat's browser may connect: the filtering proxy every request goes through.
//!
//! Chrome is started with `--proxy-server` pointing here and `--proxy-bypass-list=<-loopback>`, so
//! `localhost` goes through it too. The proxy resolves names itself and connects to the address it
//! checked, so a name can't be made to point somewhere else in between (DNS rebinding). Allowed:
//! this chat's port range on loopback (`$TURNOUT_PORT_RANGE_START`–`$TURNOUT_PORT_RANGE_END`), ports found open for chats of
//! its project on this node (a subagent's dev server), and public addresses.
//! Refused: every other port of this computer (Turnout's tool server, databases, other projects),
//! private networks, link-local and cloud metadata addresses, CGNAT, IPv6 ULA and link-local.
//! It protects against pages (and agents sent there by one), not against the agent itself.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// The longest request head the proxy reads.
const MAX_HEAD: usize = 64 * 1024;

/// Ports of this computer a chat's browser may reach.
#[derive(Clone)]
pub struct Allowed {
    /// The chat's block.
    pub block: RangeInclusive<u16>,
    /// Whether a port is open for a chat of its project on this node (asked at each connection).
    pub others: Option<Arc<dyn Fn(u16) -> bool + Send + Sync>>,
}

impl Allowed {
    /// The block only.
    pub fn block(block: RangeInclusive<u16>) -> Self {
        Self {
            block,
            others: None,
        }
    }

    pub fn allows(&self, port: u16) -> bool {
        self.block.contains(&port) || self.others.as_ref().is_some_and(|f| f(port))
    }
}

/// Why `ip:port` may not be reached, if it may not.
pub fn check(ip: IpAddr, port: u16, ports: &Allowed) -> Result<(), String> {
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    };
    let refused = |why: &str| Err(format!("{ip} is {why}"));
    if ip.is_loopback() {
        return match ports.allows(port) {
            true => Ok(()),
            false => Err(format!(
                "{} is a port of this computer outside this chat's ports ({}-{}), and none of \
                 its project's chats listens there",
                SocketAddr::new(ip, port),
                ports.block.start(),
                ports.block.end()
            )),
        };
    }
    match ip {
        IpAddr::V4(v4) => match v4.octets() {
            [169, 254, 169, 254] => refused("the cloud metadata address"),
            [169, 254, ..] => refused("a link-local address"),
            [10, ..] | [192, 168, ..] => refused("an address of a private network"),
            [172, b, ..] if (16..32).contains(&b) => refused("an address of a private network"),
            [100, b, ..] if (64..128).contains(&b) => refused("a shared (CGNAT) address"),
            [0, ..] => refused("not a usable address"),
            [198, b, ..] if b == 18 || b == 19 => refused("a benchmarking address"),
            [a, ..] if a >= 224 => refused("a multicast or reserved address"),
            _ => Ok(()),
        },
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            if v6.is_unspecified() || v6.is_multicast() {
                refused("not a usable address")
            } else if first & 0xfe00 == 0xfc00 {
                refused("a unique local (private) address")
            } else if first & 0xffc0 == 0xfe80 {
                refused("a link-local address")
            } else if let Some(v4) = nat64(v6) {
                check(IpAddr::V4(v4), port, ports)
            } else {
                Ok(())
            }
        }
    }
}

/// The IPv4 address inside a NAT64 one (`64:ff9b::/96`).
fn nat64(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = v6.segments();
    (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]).then(|| {
        let o = v6.octets();
        Ipv4Addr::new(o[12], o[13], o[14], o[15])
    })
}

/// The addresses a name resolved to that may be reached, in order; else why none may.
pub fn pick(addrs: &[SocketAddr], ports: &Allowed) -> Result<Vec<SocketAddr>, String> {
    let mut why = None;
    let mut ok = Vec::new();
    for a in addrs {
        match check(a.ip(), a.port(), ports) {
            Ok(()) => ok.push(*a),
            Err(e) => {
                why.get_or_insert(e);
            }
        }
    }
    match ok.is_empty() {
        false => Ok(ok),
        true => Err(why.unwrap_or_else(|| "the name resolves to nothing".into())),
    }
}

/// Resolve `host` and choose where to connect.
async fn resolve(host: &str, port: u16, ports: &Allowed) -> Result<Vec<SocketAddr>, String> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("{host} could not be resolved: {e}"))?
        .collect();
    pick(&addrs, ports).map_err(|why| match host.parse::<IpAddr>() {
        Ok(_) => why,
        Err(_) => format!("{host} resolves to {why}"),
    })
}

/// The proxy of one browser.
pub struct Proxy {
    addr: SocketAddr,
    ports: Arc<Mutex<Allowed>>,
    refused: Arc<Mutex<Option<String>>>,
    stop: CancellationToken,
}

impl Proxy {
    pub async fn start(ports: Allowed) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let ports = Arc::new(Mutex::new(ports));
        let refused = Arc::new(Mutex::new(None));
        let stop = CancellationToken::new();
        let (p, r, s) = (ports.clone(), refused.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                let conn = tokio::select! {
                    c = listener.accept() => c,
                    () = s.cancelled() => break,
                };
                let Ok((conn, _)) = conn else { continue };
                let (p, r, s) = (p.clone(), r.clone(), s.clone());
                tokio::spawn(async move {
                    tokio::select! {
                        _ = serve(conn, &p, &r) => {}
                        () = s.cancelled() => {}
                    }
                });
            }
        });
        Ok(Self {
            addr,
            ports,
            refused,
            stop,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The chat's ports, as they are now.
    pub fn set_ports(&self, ports: Allowed) {
        *self.ports.lock().unwrap() = ports;
    }

    /// Why the last connection was refused, once.
    pub fn take_refused(&self) -> Option<String> {
        self.refused.lock().unwrap().take()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn serve(
    conn: TcpStream,
    ports: &Mutex<Allowed>,
    refused: &Mutex<Option<String>>,
) -> anyhow::Result<()> {
    let mut client = BufReader::new(conn);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        anyhow::ensure!(head.len() < MAX_HEAD, "request head too long");
        let n = client.read_until(b'\n', &mut head).await?;
        anyhow::ensure!(n > 0, "closed before the request head ended");
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let (method, target, version) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or("HTTP/1.1"),
    );
    let (host, port, path) = match parse_target(method, target) {
        Some(t) => t,
        None => {
            return answer(
                client.get_mut(),
                400,
                "Turnout's browser proxy: bad request",
            )
            .await;
        }
    };
    let range = ports.lock().unwrap().clone();
    let to = match resolve(&host, port, &range).await {
        Ok(a) => a,
        Err(why) => {
            let why = format!("Turnout refused the connection: {why}.");
            *refused.lock().unwrap() = Some(why.clone());
            if method.eq_ignore_ascii_case("CONNECT") {
                return answer(client.get_mut(), 403, &why).await;
            }
            // No answer at all: Chrome takes a 403 for the page itself, and the navigation
            // would look like it worked.
            return Ok(());
        }
    };
    // `localhost` is ::1 and 127.0.0.1; a dev server often listens on one of them only.
    let mut upstream = None;
    let mut failed = None;
    for a in to {
        match TcpStream::connect(a).await {
            Ok(s) => {
                upstream = Some(s);
                break;
            }
            Err(e) => failed = Some(e),
        }
    }
    let Some(mut upstream) = upstream else {
        let e = failed.map(|e| e.to_string()).unwrap_or_default();
        let why = format!("Could not connect to {host}:{port}: {e}");
        return answer(client.get_mut(), 502, &why).await;
    };
    if method.eq_ignore_ascii_case("CONNECT") {
        client
            .get_mut()
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
    } else {
        // One request per connection: the next may be for another host.
        let mut out = format!("{method} {path} {version}\r\n");
        for l in lines.filter(|l| !l.is_empty()) {
            let name = l.split(':').next().unwrap_or_default().trim();
            let hop = [
                "proxy-connection",
                "proxy-authorization",
                "connection",
                "keep-alive",
            ];
            if !hop.iter().any(|h| name.eq_ignore_ascii_case(h)) {
                out.push_str(l);
                out.push_str("\r\n");
            }
        }
        out.push_str("Connection: close\r\n\r\n");
        upstream.write_all(out.as_bytes()).await?;
    }
    let buffered = client.buffer().to_vec();
    upstream.write_all(&buffered).await?;
    let mut client = client.into_inner();
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// Host, port and the path to send on, from a proxy request's target.
fn parse_target(method: &str, target: &str) -> Option<(String, u16, String)> {
    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = target.rsplit_once(':')?;
        return Some((host.to_owned(), port.parse().ok()?, String::new()));
    }
    let url = reqwest::Url::parse(target).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?.to_owned();
    let port = url.port_or_known_default()?;
    let mut path = url.path().to_owned();
    if let Some(q) = url.query() {
        path = format!("{path}?{q}");
    }
    Some((host, port, path))
}

async fn answer(conn: &mut TcpStream, status: u16, body: &str) -> anyhow::Result<()> {
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        _ => "Bad Gateway",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    conn.write_all(head.as_bytes()).await?;
    conn.write_all(body.as_bytes()).await?;
    conn.shutdown().await?;
    let mut rest = [0; 512];
    let _ = conn.read(&mut rest).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ports() -> Allowed {
        Allowed {
            block: 20100..=20109,
            others: Some(Arc::new(|p| p == 5173)),
        }
    }

    fn ok(ip: &str, port: u16) -> bool {
        check(ip.parse().unwrap(), port, &ports()).is_ok()
    }

    #[test]
    fn loopback_only_on_the_chats_own_ports_and_its_projects_open_ones() {
        assert!(ok("127.0.0.1", 20100) && ok("127.0.0.1", 20109) && ok("::1", 20105));
        // A subagent's dev server.
        assert!(ok("127.0.0.1", 5173));
        assert!(!ok("127.0.0.1", 5432) && !ok("127.0.0.1", 20110) && !ok("127.0.0.2", 22));
        assert!(!ok("::ffff:127.0.0.1", 5432));
        let why = check("127.0.0.1".parse().unwrap(), 6379, &ports()).unwrap_err();
        assert!(why.contains("20100-20109"), "{why}");
        assert!(check("127.0.0.1".parse().unwrap(), 5173, &Allowed::block(1..=2)).is_err());
    }

    #[test]
    fn private_link_local_and_metadata_addresses_are_refused() {
        for ip in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "fd00::1",
            "fe80::1",
            "::",
            "::ffff:10.0.0.1",
            "64:ff9b::a9fe:a9fe",
        ] {
            assert!(!ok(ip, 80), "{ip} should be refused");
        }
        let why = check("169.254.169.254".parse().unwrap(), 80, &ports()).unwrap_err();
        assert!(why.contains("metadata"), "{why}");
    }

    #[test]
    fn public_addresses_are_allowed() {
        for ip in [
            "1.1.1.1",
            "172.32.0.1",
            "8.8.8.8",
            "2606:4700::1111",
            "100.128.0.1",
        ] {
            assert!(ok(ip, 443), "{ip} should be allowed");
        }
    }

    #[test]
    fn a_name_that_rebinds_to_a_private_address_gets_no_connection() {
        // What a rebinding name resolves to: only the allowed address is used, and a name that
        // has only private ones is refused.
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert_eq!(
            pick(&[a("10.0.0.1:80"), a("93.184.216.34:80")], &ports()),
            Ok(vec![a("93.184.216.34:80")])
        );
        assert!(pick(&[a("192.168.0.10:80"), a("127.0.0.1:80")], &ports()).is_err());
    }

    #[test]
    fn targets() {
        assert_eq!(
            parse_target("GET", "http://localhost:10100/a?b=1"),
            Some(("localhost".into(), 10100, "/a?b=1".into()))
        );
        assert_eq!(
            parse_target("CONNECT", "[::1]:443"),
            Some(("[::1]".into(), 443, String::new()))
        );
        assert_eq!(parse_target("GET", "file:///etc/passwd"), None);
    }

    async fn through(proxy: &Proxy, req: &str) -> String {
        let mut c = TcpStream::connect(proxy.addr()).await.unwrap();
        c.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn the_proxy_forwards_to_the_workspace_port_and_refuses_others() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = server.accept().await {
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap();
                let req = String::from_utf8_lossy(&b[..n]).into_owned();
                let line = req.lines().next().unwrap_or_default().to_owned();
                let body = format!("saw {line}");
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(r.as_bytes()).await.unwrap();
            }
        });
        let proxy = Proxy::start(Allowed::block(port..=port)).await.unwrap();
        let req = format!(
            "GET http://localhost:{port}/x HTTP/1.1\r\nHost: localhost:{port}\r\nProxy-Connection: keep-alive\r\n\r\n"
        );
        let out = through(&proxy, &req).await;
        assert!(out.ends_with("saw GET /x HTTP/1.1"), "{out}");
        assert!(proxy.take_refused().is_none());

        proxy.set_ports(Allowed::block(1..=2));
        let out = through(&proxy, &req).await;
        assert_eq!(out, "", "refused without an answer");
        assert!(
            proxy
                .take_refused()
                .unwrap()
                .contains("outside this chat's ports")
        );
        let out = through(
            &proxy,
            "CONNECT 10.0.0.1:443 HTTP/1.1\r\nHost: 10.0.0.1:443\r\n\r\n",
        )
        .await;
        assert!(
            out.starts_with("HTTP/1.1 403") && out.contains("private network"),
            "{out}"
        );
    }
}
