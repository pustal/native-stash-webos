//! **What a typed server address could mean**, as the origins to try in order.
//!
//! For Stash the server's own port is 9999 ([`server_ports`]); the rest of this note describes the
//! Jellyfin defaults this module began with, which still apply when the Stash backend is off.
//!
//! `Origin::parse` fills a missing port with PMS's 32400, which is never where Jellyfin listens, and
//! a person at a television types `192.168.1.20` or `jellyfin.example.com` far more often than a
//! whole URL. So a missing scheme or port becomes a short list instead of one guess: Jellyfin's own
//! ports (8096 plaintext, 8920 TLS) and the reverse-proxy ones (80, 443), the likely one first — a
//! LAN address is usually the bare server, a domain name usually sits behind https. A path after
//! the address is where the server's API is mounted (`Origin::mount`), and every guess keeps it.
use crate::catalog::{Origin, Scheme};

/// The origins `input` may name, best guess first. Empty when it cannot be an address at all.
pub fn candidates(input: &str) -> Vec<Origin> {
    let s = input.trim();
    let (scheme, rest) = match s.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" => (Some(false), rest),
            "https" => (Some(true), rest),
            _ => return Vec::new(),
        },
        None => (None, s),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // What follows the authority is where the API is mounted (`https://host/jellyfin`, issue
    // #52), `""` for none; a path that cannot be a mount is not an address.
    let Some(mount) = crate::catalog::origin::normalize_mount(&rest[authority.len()..]) else { return Vec::new() };
    let authority = authority.rsplit('@').next().unwrap_or("");
    let Some((host, port)) = split_host_port(authority) else { return Vec::new() };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
        return Vec::new();
    }
    let plain = |p: i32| (false, p);
    let tls = |p: i32| (true, p);
    let (own, own_tls) = server_ports();
    let tries: Vec<(bool, i32)> = match (scheme, port) {
        (Some(t), Some(p)) => vec![(t, p)],
        (Some(false), None) => vec![plain(own), plain(80)],
        (Some(true), None) => vec![tls(443), tls(own_tls)],
        (None, Some(p)) if p == 443 || p == own_tls && own_tls != own => vec![tls(p), plain(p)],
        (None, Some(p)) => vec![plain(p), tls(p)],
        (None, None) if looks_local(host) => vec![plain(own), tls(own_tls), plain(80), tls(443)],
        (None, None) => vec![tls(443), plain(own), tls(own_tls), plain(80)],
    };
    tries
        .into_iter()
        .filter_map(|(tls, port)| {
            Origin::new(if tls { Scheme::Https } else { Scheme::Http }, host, port).with_mount(&mount)
        })
        .collect()
}

/// The server's own ports when the address names none: `(plaintext, TLS)`. Stash listens on 9999
/// for both (it serves TLS on the same port once given a certificate); Jellyfin on 8096 and 8920.
fn server_ports() -> (i32, i32) {
    if crate::stash::active() { (9999, 9999) } else { (8096, 8920) }
}

/// `host[:port]`, a v6 literal bracketed. `None` for a written port that is not dialable.
fn split_host_port(authority: &str) -> Option<(&str, Option<i32>)> {
    let port = |p: &str| p.parse::<i32>().ok().filter(|p| (1..=65535).contains(p));
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        return match after.strip_prefix(':') {
            Some(p) => Some((host, Some(port(p)?))),
            None if after.is_empty() => Some((host, None)),
            None => None,
        };
    }
    match authority.matches(':').count() {
        0 => Some((authority, None)),
        1 => {
            let (host, p) = authority.split_once(':')?;
            Some((host, Some(port(p)?)))
        }
        // An unbracketed v6 literal carries no port.
        _ => Some((authority, None)),
    }
}

/// An address that is almost certainly on this network: an IP literal, `localhost`, a dotless
/// name, or an mDNS `.local` / `.lan` / `.home` name.
fn looks_local(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h.parse::<std::net::IpAddr>().is_ok()
        || !h.contains('.')
        || [".local", ".lan", ".home", ".internal"].iter().any(|s| h.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bases(input: &str) -> Vec<String> {
        candidates(input).iter().map(Origin::base).collect()
    }

    #[test]
    fn a_whole_url_is_taken_at_its_word() {
        assert_eq!(bases("http://10.0.0.2:8096"), ["http://10.0.0.2:8096"]);
        assert_eq!(bases("  HTTPS://jf.example.com:8443/web/index.html "), ["https://jf.example.com:8443"]);
    }

    #[test]
    fn a_missing_port_tries_jellyfin_before_the_proxy_port() {
        assert_eq!(bases("http://10.0.0.2"), ["http://10.0.0.2:8096", "http://10.0.0.2:80"]);
        assert_eq!(bases("https://jf.example.com/"), ["https://jf.example.com:443", "https://jf.example.com:8920"]);
    }

    #[test]
    fn a_bare_lan_address_is_the_server_itself_first() {
        assert_eq!(
            bases("192.168.1.20"),
            ["http://192.168.1.20:8096", "https://192.168.1.20:8920", "http://192.168.1.20:80", "https://192.168.1.20:443"]
        );
        assert_eq!(bases("nas")[0], "http://nas:8096");
        assert_eq!(bases("media.local")[0], "http://media.local:8096");
    }

    #[test]
    fn a_bare_domain_is_https_first() {
        assert_eq!(bases("jellyfin.example.com")[0], "https://jellyfin.example.com:443");
    }

    #[test]
    fn a_bare_port_decides_the_scheme_order() {
        assert_eq!(bases("10.0.0.2:8096"), ["http://10.0.0.2:8096", "https://10.0.0.2:8096"]);
        assert_eq!(bases("10.0.0.2:8920"), ["https://10.0.0.2:8920", "http://10.0.0.2:8920"]);
    }

    #[test]
    fn v6_literals_keep_their_brackets_out_of_the_host() {
        assert_eq!(bases("http://[fd00::2]:8096"), ["http://[fd00::2]:8096"]);
        assert_eq!(bases("fd00::2")[0], "http://[fd00::2]:8096");
    }

    /// Issue #52: the path after the address is where the API lives, for every guess; the web
    /// client's own page is not a mount, and a path that cannot be one is not an address.
    #[test]
    fn a_path_after_the_address_is_the_mount_of_every_guess() {
        let urls = |s: &str| candidates(s).iter().map(Origin::server_url).collect::<Vec<_>>();
        assert_eq!(urls("https://aio.example.com/jellyfin"), ["https://aio.example.com:443/jellyfin", "https://aio.example.com:8920/jellyfin"]);
        assert_eq!(urls("192.168.1.20:8096/jf/")[0], "http://192.168.1.20:8096/jf");
        assert_eq!(urls("http://10.0.0.2:8096/web/index.html#!/home.html"), ["http://10.0.0.2:8096"]);
        assert!(candidates("http://10.0.0.2:8096/a/../b").is_empty());
    }

    #[test]
    fn nonsense_is_no_address() {
        for s in ["", "   ", "http://", "ftp://x", "10.0.0.2:99999", "10.0.0.2:abc", "my server"] {
            assert!(candidates(s).is_empty(), "{s:?}");
        }
    }
}
