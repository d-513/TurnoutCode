//! `fetch` for a dashboard's backend (mode *Everything*): public addresses only, never the Hub's own
//! network.
//!
//! The name is resolved **here**, every address must be public, and the connection is pinned to
//! exactly the addresses that were checked (so a second lookup by the HTTP client can't answer
//! differently). Redirects are followed by hand, at most [`REDIRECTS`], each one checked the same way.
//! No cookies, no proxy, no `Host` of the script's choosing, 10 s and 1 MiB in all.

use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

pub const REDIRECTS: usize = 5;
pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_BODY: usize = 1024 * 1024;
const MAX_REQUEST_BODY: usize = 256 * 1024;
const MAX_HEADERS: usize = 30;

/// Headers a script never sets: they would change who the request is for, or how it is framed.
const FORBIDDEN: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "keep-alive",
    "proxy-authorization",
    "proxy-authenticate",
    "proxy-connection",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
];

/// One request to one address, without redirects.
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub method: String,
    pub url: reqwest::Url,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// The two things `fetch` needs from the network, so that tests need none.
#[async_trait::async_trait]
pub trait Net: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
    /// This computer's own addresses, each with how many bits of it are its network's.
    fn own(&self) -> Result<Vec<(IpAddr, u32)>, String>;
    /// Send `hop` and read the answer (at most [`MAX_BODY`]). Connect only to `pinned`.
    async fn send(&self, hop: &Hop, pinned: &[SocketAddr]) -> Result<Reply, String>;
}

pub struct SystemNet;

#[async_trait::async_trait]
impl Net for SystemNet {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        let found = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("{host} can't be looked up: {e}"))?;
        Ok(found.map(|a| a.ip()).collect())
    }

    fn own(&self) -> Result<Vec<(IpAddr, u32)>, String> {
        interfaces().map_err(|e| format!("this computer's addresses can't be read: {e}"))
    }

    async fn send(&self, hop: &Hop, pinned: &[SocketAddr]) -> Result<Reply, String> {
        let mut b = crate::tls::http()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(TIMEOUT)
            .connect_timeout(TIMEOUT)
            .user_agent("turnout-dashboard")
            .pool_max_idle_per_host(0);
        if let Host::Domain(host) = host_of(&hop.url)? {
            b = b.resolve_to_addrs(&host, pinned);
        }
        let client = b.build().map_err(|e| format!("no client: {e}"))?;
        let method = reqwest::Method::from_bytes(hop.method.as_bytes())
            .map_err(|_| format!("{:?} is not a method", hop.method))?;
        let mut req = client.request(method, hop.url.clone());
        for (k, v) in &hop.headers {
            req = req.header(k, v);
        }
        if let Some(b) = &hop.body {
            req = req.body(b.clone());
        }
        let mut res = req.send().await.map_err(describe)?;
        let status = res.status().as_u16();
        let headers = res
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(describe)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(format!("the answer is longer than {} KiB", MAX_BODY / 1024));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

fn describe(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "the request took longer than 10 s".into()
    } else if e.is_connect() {
        "could not connect".into()
    } else {
        // Without the URL: it may carry what the script put there.
        format!("the request failed: {}", e.without_url())
    }
}

enum Host {
    Ip(IpAddr),
    Domain(String),
}

/// The host of an address: an IP (any spelling of one, which the URL parser has normalized) or a name.
fn host_of(url: &reqwest::Url) -> Result<Host, String> {
    let h = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or("the address has no host")?;
    let bare = h.trim_start_matches('[').trim_end_matches(']');
    Ok(match bare.parse::<IpAddr>() {
        Ok(ip) => Host::Ip(ip),
        Err(_) => Host::Domain(h.to_owned()),
    })
}

// ---- which addresses are public ---------------------------------------------------------------

/// Whether `ip` is an address of the public internet. Everything that is private, local, shared,
/// reserved or for documentation is not, nor is anything that embeds one.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => public_v4(a),
        IpAddr::V6(a) => public_v6(a),
    }
}

fn public_v4(a: Ipv4Addr) -> bool {
    let [a0, a1, a2, _] = a.octets();
    !(a0 == 0 // "this network"
        || a0 == 10
        || a0 == 127
        || (a0 == 100 && (64..128).contains(&a1)) // carrier-grade NAT, also Alibaba's metadata
        || (a0 == 169 && a1 == 254) // link-local, cloud metadata
        || (a0 == 172 && (16..32).contains(&a1))
        || (a0 == 192 && a1 == 0 && a2 == 0) // IETF protocol assignments
        || (a0 == 192 && a1 == 0 && a2 == 2)
        || (a0 == 192 && a1 == 88 && a2 == 99) // old 6to4 relay
        || (a0 == 192 && a1 == 168)
        || (a0 == 198 && (18..20).contains(&a1)) // benchmarking
        || (a0 == 198 && a1 == 51 && a2 == 100)
        || (a0 == 203 && a1 == 0 && a2 == 113)
        || a0 >= 224) // multicast, reserved, broadcast
}

fn public_v6(a: Ipv6Addr) -> bool {
    let s = a.segments();
    let embedded =
        |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    // ::ffff:a.b.c.d (mapped) and ::a.b.c.d (the old "compatible" form) are that IPv4 address.
    if s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0) {
        return public_v4(embedded(s[6], s[7]))
            && a != Ipv6Addr::UNSPECIFIED
            && a != Ipv6Addr::LOCALHOST;
    }
    // NAT64 (64:ff9b::/96): the IPv4 address it reaches. The local-use range (/48) is never public.
    if s[0] == 0x64 && s[1] == 0xff9b {
        return s[2..6] == [0; 4] && public_v4(embedded(s[6], s[7]));
    }
    // Only global unicast (2000::/3) is left; everything else (ULA, link-local, site-local,
    // multicast, loopback, unspecified, ...) is not public.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    // 6to4 (2002::/16) reaches the IPv4 address inside it.
    if s[0] == 0x2002 {
        return public_v4(embedded(s[1], s[2]));
    }
    let protocol_assignments = s[0] == 0x2001 && s[1] < 0x0200; // 2001::/23: Teredo, ORCHID, ...
    let documentation = (s[0] == 0x2001 && s[1] == 0x0db8) || (s[0] == 0x3fff && s[1] < 0x1000);
    !(protocol_assignments || documentation)
}

/// Whether `ip` is this computer or one in a network it is in. With IPv6 (and on rented servers) those
/// have public addresses too, but a firewall usually lets only neighbours in.
fn is_near(ip: IpAddr, own: &[(IpAddr, u32)]) -> bool {
    let ip = reached(ip);
    own.iter().any(|(mine, bits)| match (ip, mine) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let far = 32 - (*bits).clamp(16, 32);
            u32::from(a) >> far == u32::from(*b) >> far
        }
        // An address handed out alone (/128) is in a /64 like the others.
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let far = 128 - (*bits).clamp(48, 64);
            u128::from(a) >> far == u128::from(*b) >> far
        }
        _ => false,
    })
}

/// The IPv4 address that a public IPv6 one stands for, see [`public_v6`].
fn reached(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(a) = ip else { return ip };
    let s = a.segments();
    let v4 = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)).into();
    match s[0] {
        0 | 0x64 => v4(s[6], s[7]),
        0x2002 => v4(s[1], s[2]),
        _ => ip,
    }
}

fn interfaces() -> std::io::Result<Vec<(IpAddr, u32)>> {
    let read = |a: *const libc::sockaddr| -> Option<IpAddr> {
        // SAFETY: null, or an address of the family it names, from `getifaddrs`.
        unsafe {
            match i32::from(a.as_ref()?.sa_family) {
                libc::AF_INET => {
                    let a = &*a.cast::<libc::sockaddr_in>();
                    Some(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)).into())
                }
                libc::AF_INET6 => {
                    let a = &*a.cast::<libc::sockaddr_in6>();
                    Some(Ipv6Addr::from(a.sin6_addr.s6_addr).into())
                }
                _ => None,
            }
        }
    };
    let mut list = std::ptr::null_mut();
    // SAFETY: `list` is ours; what it points to is read before it is given back.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut out = Vec::new();
        let mut at = list;
        while let Some(i) = at.as_ref() {
            if let Some(ip) = read(i.ifa_addr) {
                let bits = match read(i.ifa_netmask) {
                    Some(IpAddr::V4(m)) => m.to_bits().leading_ones(),
                    Some(IpAddr::V6(m)) => m.to_bits().leading_ones(),
                    None => u32::MAX,
                };
                out.push((ip, bits));
            }
            at = i.ifa_next;
        }
        libc::freeifaddrs(list);
        Ok(out)
    }
}

// ---- fetch ------------------------------------------------------------------------------------

fn text(v: &Value) -> Option<&str> {
    v.as_str()
}

/// `fetch(url, options)` of a backend: `{status, headers, text}` or the words it throws.
pub async fn fetch(net: &dyn Net, url: &str, options: &Value) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    match tokio::time::timeout_at(deadline, fetch_inner(net, url, options)).await {
        Ok(r) => r,
        Err(_) => Err("the request took longer than 10 s".into()),
    }
}

async fn fetch_inner(net: &dyn Net, url: &str, options: &Value) -> Result<Value, String> {
    let mut method = options
        .get("method")
        .and_then(text)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    if !["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&method.as_str()) {
        return Err(format!("fetch: {method} is not a method it may use"));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(h) = options.get("headers").filter(|h| !h.is_null()) {
        let h = h.as_object().ok_or("fetch: headers must be an object")?;
        if h.len() > MAX_HEADERS {
            return Err("fetch: too many headers".into());
        }
        for (k, v) in h {
            let k = k.trim().to_ascii_lowercase();
            let v = text(v).ok_or("fetch: header values must be strings")?;
            if FORBIDDEN.contains(&k.as_str()) || k.starts_with("proxy-") || k.starts_with("sec-") {
                return Err(format!("fetch: the header {k} can't be set"));
            }
            if k.is_empty()
                || !k
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
                || v.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                || v.len() > 8192
            {
                return Err(format!("fetch: the header {k} is not valid"));
            }
            headers.push((k, v.to_owned()));
        }
    }
    let mut body: Option<Vec<u8>> = match options.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone().into_bytes()),
        Some(v) => {
            if !headers.iter().any(|(k, _)| k == "content-type") {
                headers.push(("content-type".into(), "application/json".into()));
            }
            Some(serde_json::to_vec(v).map_err(|e| format!("fetch: body: {e}"))?)
        }
    };
    if body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BODY) {
        return Err("fetch: the body is longer than 256 KiB".into());
    }
    if matches!(method.as_str(), "GET" | "HEAD") && body.is_some() {
        return Err(format!("fetch: {method} has no body"));
    }

    let mut url =
        reqwest::Url::parse(url.trim()).map_err(|_| format!("fetch: {url:?} is not a URL"))?;
    for hop in 0..=REDIRECTS {
        let pinned = check_url(net, &url).await?;
        let req = Hop {
            method: method.clone(),
            url: url.clone(),
            headers: headers.clone(),
            body: body.clone(),
        };
        let reply = net
            .send(&req, &pinned)
            .await
            .map_err(|e| format!("fetch: {e}"))?;
        let location = reply
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.clone());
        if matches!(reply.status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = location
        {
            if hop == REDIRECTS {
                return Err(format!("fetch: more than {REDIRECTS} redirects"));
            }
            let next = url
                .join(&location)
                .map_err(|_| "fetch: the redirect goes nowhere".to_owned())?;
            // Like browsers: these turn into a GET without the body; 307 and 308 keep both.
            if matches!(reply.status, 301..=303) && method != "HEAD" {
                method = "GET".into();
                body = None;
                headers.retain(|(k, _)| k != "content-type");
            }
            // What authenticates a request is not sent on to another place.
            if next.origin() != url.origin() {
                headers.retain(|(k, _)| !matches!(k.as_str(), "authorization" | "cookie"));
            }
            url = next;
            continue;
        }
        let mut hs = serde_json::Map::new();
        for (k, v) in reply.headers {
            hs.insert(k.to_ascii_lowercase(), Value::String(v));
        }
        return Ok(json!({
            "status": reply.status,
            "headers": hs,
            "text": String::from_utf8_lossy(&reply.body),
        }));
    }
    Err(format!("fetch: more than {REDIRECTS} redirects"))
}

/// The addresses to connect to for `url`, if all of them are public.
async fn check_url(net: &dyn Net, url: &reqwest::Url) -> Result<Vec<SocketAddr>, String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("fetch: only http and https, not {}", url.scheme()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("fetch: no user name or password in the address".into());
    }
    let port = url
        .port_or_known_default()
        .ok_or("fetch: the address has no port")?;
    let ips: Vec<IpAddr> = match host_of(url).map_err(|e| format!("fetch: {e}"))? {
        Host::Ip(a) => vec![a],
        Host::Domain(d) => net
            .resolve(&d, port)
            .await
            .map_err(|e| format!("fetch: {e}"))?,
    };
    if ips.is_empty() {
        return Err("fetch: that name has no address".into());
    }
    let own = net.own()?;
    let bad = ips
        .iter()
        .find(|ip| !is_public(**ip) || is_near(**ip, &own));
    if let Some(bad) = bad {
        return Err(format!(
            "fetch: {bad} is not a public address: dashboards may reach the internet, never this network"
        ));
    }
    Ok(ips
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_public() {
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.100.100.200",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "::",
            "::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::10.0.0.1",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2002:a00:1::",
            "2001::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "93.184.216.34",
            "::ffff:8.8.8.8",
            "2606:4700:4700::1111",
            "64:ff9b::808:808",
            "2002:808:808::",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn what_is_near() {
        let own = [
            ("203.0.115.7".parse().unwrap(), 24),
            ("198.50.0.9".parse().unwrap(), 0),
            ("2a01:4f8:1:2::5".parse().unwrap(), 128),
        ];
        for (ip, near) in [
            ("203.0.115.7", true),
            ("203.0.115.200", true),
            ("203.0.116.7", false),
            ("::ffff:203.0.115.7", true),
            ("64:ff9b::cb00:7307", true),
            ("2002:cb00:7307::1", true),
            // A network that is said to be everything is not.
            ("198.50.3.1", true),
            ("8.8.8.8", false),
            ("2a01:4f8:1:2:aaaa::1", true),
            ("2a01:4f8:1:3::1", false),
        ] {
            assert_eq!(is_near(ip.parse().unwrap(), &own), near, "{ip}");
        }
        let here = SystemNet.own().unwrap();
        assert!(
            here.contains(&("127.0.0.1".parse().unwrap(), 8)),
            "{here:?}"
        );
    }
}
