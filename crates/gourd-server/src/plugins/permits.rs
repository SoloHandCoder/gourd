//! What the owner of the server allows a plugin: ports, addresses, players without an account, translating packets.
//! It is written in `gourd.toml` under `[plugins."Name"]`, and nothing is allowed that isn't there.
use anyhow::{Context, Result, bail};
use gourd_plugin_types::Permit;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;

/// The section of one plugin in `gourd.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grant {
    /// `udp:24454`, `tcp:8080` or `udp:19132-19140`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listen: Vec<String>,
    /// `example.com:443`, `*.example.com:443`, `example.com` for all ports or `*` for everything on the internet.
    /// Addresses at home such as `192.168.1.5:3306` or `localhost:3306` must be here themselves.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub connect: Vec<String>,
    /// Let in players without checking their account.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub virtual_players: bool,
    /// Read and change everything clients of other versions send and get.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub translate: bool,
    /// Show its tabs in the launcher. Only the launcher looks at this.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub launcher_tab: bool,
}

#[derive(Default)]
pub struct Permits {
    grant: Grant,
    /// For UDP and TCP.
    udp: Vec<RangeInclusive<u16>>,
    tcp: Vec<RangeInclusive<u16>>,
    /// Host in lower case, `None` for everything, and the port, `None` for all.
    connect: Vec<(Option<String>, Option<u16>)>,
}

/// Splits `host:port`, `host` and `[::1]:port`.
pub fn split_host(s: &str) -> Result<(String, Option<u16>)> {
    let clean = |h: &str| h.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    if s.parse::<IpAddr>().is_ok() {
        return Ok((clean(s), None));
    }
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) if !p.ends_with(']') => (h, Some(p.parse().with_context(|| format!("{p:?} is not a port"))?)),
        _ => (s, None),
    };
    if host.is_empty() || host.contains(['/', ' ', '@']) {
        bail!("{s:?} should look like \"example.com:443\"");
    }
    Ok((clean(host), port))
}

impl Permits {
    /// Leaves out entries that make no sense, and returns what is wrong with them.
    pub fn new(grant: Grant) -> (Self, Vec<String>) {
        let (mut p, mut wrong) = (Self::default(), vec![]);
        for l in &grant.listen {
            let range = |r: &str| -> Option<RangeInclusive<u16>> {
                let (a, b) = r.split_once('-').unwrap_or((r, r));
                Some(a.trim().parse().ok()?..=b.trim().parse().ok()?)
            };
            match l.split_once(':').and_then(|(kind, r)| Some((kind, range(r)?))) {
                Some(("udp", r)) => p.udp.push(r),
                Some(("tcp", r)) => p.tcp.push(r),
                _ => wrong.push(format!("listen: {l:?} should look like \"udp:24454\", \"tcp:8080\" or \"udp:19132-19140\"")),
            }
        }
        for c in &grant.connect {
            match split_host(c) {
                Ok((h, port)) => p.connect.push((Some(h).filter(|h| h != "*"), port)),
                Err(e) => wrong.push(format!("connect: {e}")),
            }
        }
        p.grant = grant;
        (p, wrong)
    }
    fn connect(&self, host: &str, port: u16) -> bool {
        let fits = |rule: &str| rule == host || rule.strip_prefix('*').is_some_and(|end| end.starts_with('.') && host.ends_with(end));
        self.connect.iter().any(|(h, p)| h.as_deref().is_none_or(fits) && p.is_none_or(|p| p == port))
    }
    /// May it reach this address, which it got by looking up `host`? Names on the internet that lead into the owner's own
    /// network don't count, or every plugin could find a way in.
    pub fn address(&self, host: &str, to: SocketAddr) -> bool {
        let ip = to.ip().to_canonical();
        let named = |n: &str| self.connect.iter().any(|(h, p)| h.as_deref() == Some(n) && p.is_none_or(|p| p == to.port()));
        is_public(ip) || named(&ip.to_string()) || ip.is_loopback() && host == "localhost" && named("localhost")
    }
    pub fn has(&self, p: &Permit) -> bool {
        match p {
            Permit::ListenUdp(port) => self.udp.iter().any(|r| r.contains(port)),
            Permit::ListenTcp(port) => self.tcp.iter().any(|r| r.contains(port)),
            Permit::Connect(to) => split_host(to).is_ok_and(|(h, p)| self.connect(&h, p.unwrap_or(443))),
            Permit::VirtualPlayers => self.grant.virtual_players,
            Permit::Translate => self.grant.translate,
        }
    }

    /// Tells the owner what a plugin asks for and exactly how to allow it. `None` if everything is allowed already.
    pub fn explain(&self, plugin: &str, wanted: &[Permit], file: &str) -> Option<String> {
        let missing: Vec<&Permit> = wanted.iter().filter(|w| !self.has(w)).collect();
        if missing.is_empty() {
            return None;
        }
        let mut grant = self.grant.clone();
        for m in &missing {
            match m {
                Permit::ListenUdp(p) => grant.listen.push(format!("udp:{p}")),
                Permit::ListenTcp(p) => grant.listen.push(format!("tcp:{p}")),
                Permit::Connect(to) => grant.connect.push(to.clone()),
                Permit::VirtualPlayers => grant.virtual_players = true,
                Permit::Translate => grant.translate = true,
            }
        }
        let section = toml::to_string(&grant).unwrap_or_default();
        let how = if self.grant == Grant::default() { "put this at the end of" } else { "change its section in" };
        Some(format!(
            "{plugin} is not allowed to {}. If you trust it, {how} {file}, then run /plugin reload {plugin}\n\n[plugins.\"{plugin}\"]\n{section}",
            describe(&missing)
        ))
    }
}

/// For sentences such as "it is not allowed to ...".
pub fn describe(wanted: &[&Permit]) -> String {
    let what = wanted.iter().map(|w| match w {
        Permit::ListenUdp(p) => format!("take packets from anyone on UDP port {p}"),
        Permit::ListenTcp(p) => format!("take connections from anyone on TCP port {p}"),
        // from the plugin, which could try to write more lines
        Permit::Connect(to) => format!("connect to {}", to.escape_debug()),
        Permit::VirtualPlayers => "let players in without the server checking their account".into(),
        Permit::Translate => "read and change everything that clients of other versions send and get".into(),
    });
    what.collect::<Vec<_>>().join(", or to ")
}

/// Is this an address on the internet, and not in the owner's own network or on this computer?
pub fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a, b) == (100, 64 + b % 64)
                || (a, b) == (169, 254)
                || (a, b) == (172, 16 + b % 16)
                || (a, b) == (192, 168)
                || (a, b, c) == (192, 0, 0)
                || (a, b, c) == (192, 0, 2)
                || (a, b) == (198, 18 + b % 2)
                || (a, b, c) == (198, 51, 100)
                || (a, b, c) == (203, 0, 113))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let inside = |hi: u16, lo: u16| is_public(Ipv4Addr::from((hi as u32) << 16 | lo as u32).into());
            match s {
                [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => inside(hi, lo),
                [0x2002, hi, lo, ..] => inside(hi, lo),
                [0x2001, 0xdb8 | 0, ..] => false,
                // everything assigned to the internet so far
                [a, ..] => a & 0xe000 == 0x2000,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permits(listen: &[&str], connect: &[&str]) -> Permits {
        let all = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        let (p, wrong) = Permits::new(Grant { listen: all(listen), connect: all(connect), ..Grant::default() });
        assert_eq!(wrong, Vec::<String>::new());
        p
    }

    #[test]
    fn ports() {
        let p = permits(&["udp:24454", "tcp:8000-8010"], &[]);
        assert!(p.has(&Permit::ListenUdp(24454)) && p.has(&Permit::ListenTcp(8010)));
        for no in [Permit::ListenUdp(24455), Permit::ListenTcp(24454), Permit::ListenTcp(8011), Permit::ListenUdp(0), Permit::Translate] {
            assert!(!p.has(&no), "{no:?}");
        }
        let (_, wrong) = Permits::new(Grant { listen: vec!["24454".into(), "udp:x".into()], connect: vec!["http://a.b".into()], ..Grant::default() });
        assert_eq!(wrong.len(), 3);
    }
    #[test]
    fn hosts() {
        let p = permits(&[], &["Example.com:443", "*.cdn.net:80", "10.0.0.5:3306", "localhost:9"]);
        let ok = |s: &str| p.has(&Permit::Connect(s.into()));
        assert!(ok("example.com:443") && ok("EXAMPLE.com") && ok("a.b.cdn.net:80"));
        assert!(!ok("example.com:80") && !ok("evilexample.com:443") && !ok("cdn.net:80") && !ok("xcdn.net:80") && !ok("example.com.evil.org:443"));
        let to = |host: &str, a: &str| p.address(host, a.parse().unwrap());
        assert!(to("example.com", "93.184.215.14:443") && to("10.0.0.5", "10.0.0.5:3306") && to("localhost", "127.0.0.1:9"));
        // a name that leads home
        assert!(!to("example.com", "127.0.0.1:443") && !to("example.com", "10.0.0.5:443") && !to("example.com", "127.0.0.1:9"));
        let all = permits(&[], &["*"]);
        assert!(all.has(&Permit::Connect("anything.org:1".into())) && !all.address("localhost", "127.0.0.1:80".parse().unwrap()));
        assert!(!permits(&[], &[]).has(&Permit::Connect("example.com:443".into())));
    }
    #[test]
    fn public_addresses() {
        for a in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2606:4700::1", "64:ff9b::808:808"] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
        let own = "0.0.0.0 10.1.1.1 100.64.0.1 100.127.9.9 127.0.0.53 169.254.169.254 172.16.0.1 172.31.255.1 192.168.0.1 198.19.0.1 224.0.0.1 \
                   255.255.255.255 :: ::1 ::ffff:127.0.0.1 ::127.0.0.1 fe80::1 fec0::1 fd00::1 ff02::1 64:ff9b::7f00:1 2002:7f00:1:: 2001:db8::1 2001::1";
        for a in own.split_whitespace() {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
    }
    #[test]
    fn explains_what_to_write() {
        let p = permits(&["udp:1"], &[]);
        let m = p.explain("My Voice", &[Permit::ListenUdp(1), Permit::ListenUdp(24454), Permit::VirtualPlayers], "gourd.toml").unwrap();
        let section = &m[m.find("[plugins").unwrap()..];
        #[derive(Deserialize)]
        struct File {
            plugins: std::collections::HashMap<String, Grant>,
        }
        let f: File = toml::from_str(section).unwrap();
        let (p, _) = Permits::new(f.plugins["My Voice"].clone());
        assert!(p.has(&Permit::ListenUdp(1)) && p.has(&Permit::ListenUdp(24454)) && p.has(&Permit::VirtualPlayers) && !p.has(&Permit::Translate));
        assert!(p.explain("My Voice", &[Permit::ListenUdp(24454)], "gourd.toml").is_none());
    }
}
