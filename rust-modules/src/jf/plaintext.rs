//! **Connecting to a Jellyfin server without encryption** — only when the person said so, only to
//! the server they said it about, and only at the address they were asked about.
//!
//! A store build never lets a credential travel over plain http on its own
//! ([`crate::catalog::origin::CredentialPolicy::HttpsOnly`]); every request is checked at the
//! transport (`crate::http::credential_transport_allowed`). A home Jellyfin server usually speaks
//! only http, so without this module its sign-in could never be sent. What this module adds is the
//! evidence for a grant (`crate::catalog::grant::mint_jellyfin`):
//!
//! * **consent** — the person's answer for this server's own id at this exact origin, kept in the
//!   Jellyfin record (`super::store::PlaintextAllow`) and shown in Settings;
//! * **identity** — the anonymous `/System/Info/Public` at that origin, which carries no
//!   credential, answering with that same server id, under the generations the grant is bound to.
//!
//! The grant is memory only and dies with the identity (a sign-out, a switch) or the network (the
//! app returning to the foreground). [`admit`] re-proves identity over the network; [`remint`]
//! re-mints without asking the server again when it was proved on this same network generation
//! (a user switch changes who is signed in, not which machine answers at the address).
//! A developer build allows plaintext anyway and needs none of this ([`needs_consent`]).
use super::auth::AuthError;
use crate::catalog::origin::CredentialPolicy;
use crate::catalog::Origin;
use std::sync::Mutex;

/// The last proof that `server_id` answered at `origin`, and the generations it was made under.
struct Proved {
    server_id: String,
    origin: Origin,
    scope: crate::catalog::grant::GrantScope,
}

static PROVED: Mutex<Vec<Proved>> = Mutex::new(Vec::new());

/// How long the identity probe may take — it sits in front of a boot, so a server that is off must
/// not hold the app for a full request timeout.
const PROBE_TIMEOUT_S: i32 = 4;

/// Would a credential for `origin` need the person's consent in this build?
pub fn needs_consent(origin: &Origin) -> bool {
    // The build's policy alone, asked of the one authority (`catalog::grant`): a live grant does
    // not make the answer "no consent needed" — it is what the consent earned.
    !crate::catalog::grant::remembered_allowed(CredentialPolicy::build(), origin)
}

/// Is `origin` on the internet rather than a home network — for the consent step's wording, never
/// for a security decision (the grant is the same either way; the person decides). A name counts
/// as home only when everything it resolves to right now is a home-network address; one that does
/// not resolve is spoken of as the internet, the stronger warning.
pub fn on_internet(origin: &Origin) -> bool {
    use crate::catalog::probe::AddressScope;
    let home = |scope: AddressScope| scope.is_private_network() || scope == AddressScope::Loopback;
    match AddressScope::of(origin.host()).0 {
        AddressScope::Name => {
            use std::net::ToSocketAddrs;
            match (origin.host(), origin.port() as u16).to_socket_addrs() {
                Ok(addrs) => {
                    let scopes: Vec<_> = addrs.map(|a| AddressScope::of(&a.ip().to_string()).0).collect();
                    scopes.is_empty() || !scopes.into_iter().all(home)
                }
                Err(_) => true,
            }
        }
        scope => !home(scope),
    }
}

/// The device id the Stash identity probe's client is built with. A `Client` needs one, but no
/// Stash request carries it (the Stash adapter sends only the API key, and this probe sends no
/// credential at all), so a fixed name serves without reading — or creating — the saved session.
const STASH_PROBE_CLIENT_ID: &str = "native-stash-identity-probe";

/// Ask `origin` who it is — anonymously, no credential — and check it is `server_id`.
pub fn verify(origin: &Origin, server_id: &str) -> Result<(), AuthError> {
    let info = if crate::stash::active() {
        // Native Stash: a Stash server has no `/System/Info/Public` of its own (it answers that
        // path with its web interface, or 404), so it is asked the way the sign-in asked it —
        // through the Stash adapter (`super::auth::probe`), which answers from Stash's anonymous
        // GraphQL or, behind a password, its sign-in page. That yields the same id the sign-in
        // recorded, so the comparison below means the same thing for both backends.
        super::auth::probe(origin, STASH_PROBE_CLIENT_ID)?
    } else {
        jellyfin_identity(origin)?
    };
    if super::ids::normalize(&info.id) != server_id {
        nj_base::eventlog::log("security: a different server answered at a consented plaintext address — not sending credentials");
        return Err(AuthError::NotJellyfin);
    }
    Ok(())
}

/// A Jellyfin server's own anonymous `/System/Info/Public` at `origin`, within the probe timeout:
/// anything but a readable answer means whatever answered there is not a Jellyfin server.
fn jellyfin_identity(origin: &Origin) -> Result<super::models::PublicSystemInfo, AuthError> {
    let reply = crate::http::request_probe(origin, &origin.api("/System/Info/Public"), crate::http::Method::Get,
        &[crate::http::ACCEPT_JSON], 64 * 1024, PROBE_TIMEOUT_S, None)
        .map_err(|_| AuthError::Unreachable)?;
    if !reply.ok() {
        return Err(AuthError::NotJellyfin);
    }
    serde_json::from_slice(&reply.body).map_err(|_| AuthError::NotJellyfin)
}

/// **Let credentials reach `server_id` at `origin`**, if the person allowed it: prove the server's
/// identity there now, then mint the grant under the generations captured BEFORE the proof (so a
/// network change during it leaves nothing behind). `Ok` straight away where no consent is needed.
pub fn admit(origin: &Origin, server_id: &str) -> Result<(), AuthError> {
    if !needs_consent(origin) {
        return Ok(());
    }
    prove(origin, server_id)
}

/// [`admit`] where consent is needed.
fn prove(origin: &Origin, server_id: &str) -> Result<(), AuthError> {
    if super::store::plaintext_choice(server_id, origin) != Some(true) {
        return Err(AuthError::NeedsConsent);
    }
    let scope = crate::catalog::grant::scope();
    verify(origin, server_id)?;
    mint_allowed(scope, server_id, origin)
}

/// **One last request to a server the person had allowed** — the sign-out that revokes a token,
/// sent after Delete all local data has already erased the answer. The answer is passed in, read
/// before it was erased; the server is proved again first, as for any grant.
pub fn admit_for_sign_out(origin: &Origin, server_id: &str, allowed: bool) -> Result<(), AuthError> {
    if !needs_consent(origin) || granted(origin) {
        return Ok(());
    }
    if !allowed {
        return Err(AuthError::NeedsConsent);
    }
    let scope = crate::catalog::grant::scope();
    verify(origin, server_id)?;
    mint(scope, server_id, origin)
}

/// [`admit`] for an answer the caller has JUST proved — the sign-in's own probe of `origin`
/// returned `server_id` under `scope`, captured before it asked.
pub(crate) fn admit_proved(scope: crate::catalog::grant::GrantScope, origin: &Origin, server_id: &str) -> Result<(), AuthError> {
    if !needs_consent(origin) {
        return Ok(());
    }
    mint_allowed(scope, server_id, origin)
}

/// [`mint`], if the person's answer still allows it NOW (all but [`admit_for_sign_out`], whose answer
/// is erased already): a proof takes up to [`PROBE_TIMEOUT_S`],
/// and the switch in Settings may have been turned off meanwhile. The answer is read under the lock
/// [`withdraw`] takes after it has changed, so a grant is either refused here or withdrawn there.
fn mint_allowed(scope: crate::catalog::grant::GrantScope, server_id: &str, origin: &Origin) -> Result<(), AuthError> {
    let mut proved = PROVED.lock().unwrap_or_else(|e| e.into_inner());
    if super::store::plaintext_choice(server_id, origin) != Some(true) {
        return Err(AuthError::NeedsConsent);
    }
    mint_into(&mut proved, scope, server_id, origin)
}

fn mint(scope: crate::catalog::grant::GrantScope, server_id: &str, origin: &Origin) -> Result<(), AuthError> {
    mint_into(&mut PROVED.lock().unwrap_or_else(|e| e.into_inner()), scope, server_id, origin)
}

fn mint_into(proved: &mut Vec<Proved>, scope: crate::catalog::grant::GrantScope, server_id: &str, origin: &Origin) -> Result<(), AuthError> {
    crate::catalog::grant::mint_jellyfin(scope, server_id, origin).map_err(|_| AuthError::NeedsConsent)?;
    proved.retain(|p| !(p.server_id == server_id && p.origin == *origin));
    proved.push(Proved { server_id: server_id.to_owned(), origin: origin.clone(), scope });
    Ok(())
}

/// What [`admit_proved`] does in a build that needs the person's consent; a dev build admits a
/// plaintext origin without a grant, so a test of one asks for it here.
#[cfg(test)]
pub(crate) fn mint_for_test(server_id: &str, origin: &Origin) {
    mint(crate::catalog::grant::scope(), server_id, origin).expect("a plaintext origin and a named server");
}

/// After the identity moved (a sign-out: `catalog::revoke_all`; a user switched to or added:
/// `catalog::revoke_for_user_switch`), mint again every grant whose server was proved on THIS
/// network generation and is still allowed. No network: the machine at the address was proved
/// already; only who is signed in changed.
pub fn remint() {
    let now = crate::catalog::grant::scope();
    let proved: Vec<(String, Origin)> = PROVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|p| p.scope.same_network(now))
        .map(|p| (p.server_id.clone(), p.origin.clone()))
        .collect();
    for (server_id, origin) in proved {
        let _ = mint_allowed(now, &server_id, &origin);
    }
}

/// Withdraw `server_id`'s grant now — the person turned it off in Settings, and the answer is
/// already recorded ([`mint_allowed`]).
pub fn withdraw(server_id: &str) {
    let mut proved = PROVED.lock().unwrap_or_else(|e| e.into_inner());
    proved.retain(|p| p.server_id != server_id);
    crate::catalog::grant::revoke(&crate::catalog::grant::jellyfin_machine(server_id));
}

/// Is `origin` credentialed right now?
pub fn granted(origin: &Origin) -> bool {
    crate::catalog::grant::credential_allowed(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The consent step's wording: a home-network literal or this television itself is "home";
    /// any other literal is the internet.
    #[test]
    fn literals_are_home_or_internet_by_their_address() {
        for home in ["http://192.168.1.20:8096", "http://10.0.0.5:8096", "http://172.20.1.1:8096", "http://127.0.0.1:8096", "http://[fd00::5]:8096"] {
            assert!(!on_internet(&Origin::parse(home).unwrap()), "{home}");
        }
        for internet in ["http://203.0.113.9:8096", "http://8.8.8.8:80"] {
            assert!(on_internet(&Origin::parse(internet).unwrap()), "{internet}");
        }
        assert!(on_internet(&Origin::parse("http://name.invalid:8096").unwrap()), "a name that resolves to nothing gets the stronger warning");
    }

    /// Turning the switch off while the server is still being asked who it is: the answer that
    /// arrives afterwards must not bring the permission back.
    #[test]
    fn a_proof_that_lands_after_the_switch_was_turned_off_grants_nothing() {
        use std::io::{Read, Write};
        let _g = nj_base::testlock::serial();
        crate::catalog::grant::reset_for_test();
        super::super::store::forget_everything();
        PROVED.lock().unwrap().clear();
        let id = "a".repeat(32);
        let machine = crate::catalog::grant::jellyfin_machine(&id);
        // Off while the server is asked, or left on: the second shows that the proof itself works.
        for turned_off in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = Origin::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            super::super::store::set_plaintext(&id, "Living Room", &origin, true);
            let (server, at) = (id.clone(), origin.clone());
            let answering = std::thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                let _ = conn.read(&mut [0u8; 2048]);
                if turned_off {
                    super::super::store::set_plaintext(&server, "Living Room", &at, false);
                    withdraw(&server);
                }
                let body = format!(r#"{{"Id":"{server}","ServerName":"Living Room","Version":"10.11.0"}}"#);
                write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let outcome = prove(&origin, &id);
            answering.join().unwrap();
            assert_eq!(outcome.is_ok(), !turned_off, "{outcome:?}");
            assert_eq!(crate::catalog::grant::granted_origin(&machine), (!turned_off).then_some(origin));
        }
        withdraw(&id);
        super::super::store::forget_everything();
        crate::catalog::grant::reset_for_test();
    }

    /// A Jellyfin server on this machine that lives under `/jellyfin`, over plain http. Answers a
    /// sign-in, the libraries and a video, and keeps every request it was sent.
    fn server_under_a_path() -> (u16, std::sync::Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { return };
                let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let (mut request, mut chunk) = (Vec::new(), [0u8; 4096]);
                // The whole request, body included: closing on unread bytes resets the connection.
                loop {
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")
                            .and_then(|n| n.trim().parse::<usize>().ok())).unwrap_or(0);
                        if body.len() >= length { break; }
                    }
                    match conn.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("").to_owned();
                let user = "1".repeat(32);
                let id = "a".repeat(32);
                let body = match path.split('?').next().unwrap_or("") {
                    "/jellyfin/System/Info/Public" => format!(r#"{{"Id":"{id}","ServerName":"Home","Version":"10.11.0","ProductName":"Jellyfin Server","StartupWizardCompleted":true}}"#),
                    "/jellyfin/Users/AuthenticateByName" => format!(r#"{{"AccessToken":"tok-home","ServerId":"{id}","User":{{"Id":"{user}","Name":"Alex"}}}}"#),
                    "/jellyfin/UserViews" => format!(r#"{{"Items":[{{"Id":"{}","Name":"Films","Type":"CollectionFolder","CollectionType":"movies"}}],"TotalRecordCount":1}}"#, "c".repeat(32)),
                    p if p.starts_with("/jellyfin/Videos/") => "video".into(),
                    _ => String::new(),
                };
                // A video the server sends on to its neighbour, with the token that came in.
                let moved = path.starts_with("/jellyfin/Videos/moved");
                let status = if moved { "302 Found\r\nLocation: /other/Videos/1/stream?ApiKey=tok-home" }
                    else if body.is_empty() { "404 Not Found" } else { "200 OK" };
                log.lock().unwrap().push(request);
                let _ = write!(conn, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (port, seen)
    }

    /// **A store build, an allowed plain-http server under a path, from the sign-in to the video.**
    /// The requests are really sent. The neighbour at the same address was never allowed: nothing
    /// of its user's token reaches the wire, not even from the sign-out, which holds the token
    /// itself and relies on the transport to refuse it.
    #[test]
    fn a_store_build_signs_in_browses_and_plays_on_an_allowed_server_under_a_path() {
        use nj_net::stream::redirect::{open_following, FollowError, Opened, Request};
        let _g = nj_base::testlock::serial();
        let _store = crate::catalog::origin::StorePolicyForTest::new();
        let _session = crate::catalog::session::TempSession::new("jf-path-plain");
        crate::catalog::reset_servers_for_test();
        crate::catalog::grant::reset_for_test();
        super::super::seat::reset_for_test();
        super::super::store::forget_everything();
        PROVED.lock().unwrap().clear();
        let (port, seen) = server_under_a_path();
        let server = Origin::parse_server(&format!("http://127.0.0.1:{port}/jellyfin")).unwrap();
        let id = "a".repeat(32);
        let sign_in = || super::super::auth::sign_in_with_password(&server, "cid", "Alex", "pw");
        assert_eq!(sign_in().err(), Some(AuthError::NeedsConsent), "not allowed yet");
        assert!(seen.lock().unwrap().is_empty(), "and nothing was sent");

        super::super::store::set_plaintext(&id, "Home", &server, true);
        admit(&server, &id).expect("the server answers as itself");
        let who = sign_in().expect("the sign-in goes through");
        super::super::seat::register_with(&server, who.seat());
        let slot = crate::catalog::register_captured_origin_with_connection("", &server, &who.token, None, "cid",
            crate::catalog::ConnectionFacts::default());
        let client = crate::catalog::client_for(slot).expect("the server is registered with its token");
        let jf = client.jf().expect("a Jellyfin server");
        assert_eq!(jf.sections().expect("the libraries").directory.len(), 1);

        // The player gets the URL as text and takes it apart again.
        let play = |part: &str| {
            let url = crate::catalog::StreamUrl::parse(&jf.direct_play_url(part, "").to_url());
            let mut stream = nj_net::stream::http_stream_boxed();
            let opened = open_following(&mut *stream, &Request { origin: &url.origin, path: &url.path, credentials: None,
                range_from: None, deadline: None, same_origin_only: false,
                credential_gate: crate::http::credential_transport_allowed }, &mut nj_base::checkpoint::NoCheckpoint);
            nj_net::stream::http_close(&mut *stream);
            opened
        };
        let last = || seen.lock().unwrap().last().unwrap().clone();
        assert!(matches!(play("/Videos/1/stream.mkv?static=true"), Ok(Opened::Socket(_))), "the video opens");
        assert!(last().starts_with("GET /jellyfin/Videos/1/") && last().contains("tok-home"), "{}", last());

        // A redirect is asked about again, at the address and path it leads to.
        assert_eq!(play("/Videos/moved/stream.mkv?static=true").err(), Some(FollowError::Refused));
        assert!(last().starts_with("GET /jellyfin/Videos/moved/"), "nothing followed the redirect: {}", last());

        let neighbour = Origin::parse_server(&format!("http://127.0.0.1:{port}/other")).unwrap();
        let before = seen.lock().unwrap().len();
        assert!(!super::super::auth::sign_out_detached(&neighbour, "cid", "tok-other", "sam"));
        assert_eq!(seen.lock().unwrap().len(), before, "nothing was sent for the neighbour");

        super::super::store::forget_everything();
        crate::catalog::reset_servers_for_test();
        crate::catalog::grant::reset_for_test();
        super::super::seat::reset_for_test();
        PROVED.lock().unwrap().clear();
    }

    /// The re-mint after a sign-out or a switch needs the person's answer AND a proof on this same
    /// network generation; it never proves anything itself.
    #[test]
    fn remint_needs_the_answer_and_a_proof_on_this_network() {
        let _g = nj_base::testlock::serial();
        crate::catalog::grant::reset_for_test();
        super::super::store::forget_everything();
        PROVED.lock().unwrap().clear();
        let origin = Origin::parse("http://192.168.1.20:8096").unwrap();
        let machine = crate::catalog::grant::jellyfin_machine("abc");
        mint(crate::catalog::grant::scope(), "abc", &origin).unwrap();
        crate::catalog::grant::identity_changed();
        remint();
        assert!(crate::catalog::grant::granted_origin(&machine).is_none(), "no answer recorded: nothing minted");
        super::super::store::set_plaintext("abc", "Living Room", &origin, true);
        remint();
        assert_eq!(crate::catalog::grant::granted_origin(&machine), Some(origin.clone()), "allowed and proved on this network");
        crate::catalog::grant::network_changed();
        remint();
        assert!(crate::catalog::grant::granted_origin(&machine).is_none(), "a new network needs a new proof");
        withdraw("abc");
        super::super::store::forget_everything();
        crate::catalog::grant::reset_for_test();
        PROVED.lock().unwrap().clear();
    }

    /// A Stash server on this machine, over plain http, that behaves as Stash does where the
    /// identity check looks: no `/System/Info/Public` of its own (its web interface answers every
    /// unknown path), and GraphQL that answers anonymously — or, `with_password`, refuses with
    /// `401` and offers its sign-in page instead. Serves until the test process ends.
    fn stash_server(with_password: bool) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { return };
                let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let (mut request, mut chunk) = (Vec::new(), [0u8; 4096]);
                // The whole request, body included: closing on unread bytes resets the connection.
                loop {
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")
                            .and_then(|n| n.trim().parse::<usize>().ok())).unwrap_or(0);
                        if body.len() >= length { break; }
                    }
                    match conn.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("").split('?').next().unwrap_or("").to_owned();
                let (status, body) = match path.as_str() {
                    "/graphql" if with_password => ("401 Unauthorized", String::new()),
                    "/graphql" => ("200 OK", r#"{"data":{"version":{"version":"v0.32.1"},"systemStatus":{"status":"OK"}}}"#.to_owned()),
                    "/login" => ("200 OK", r#"<html><script src="/login/locale?lang=en"></script><script>localeStrings</script></html>"#.to_owned()),
                    // Stash's web interface, which is what answers a Jellyfin path.
                    _ => ("200 OK", "<!doctype html><html><body><div id=\"root\"></div></body></html>".to_owned()),
                };
                let _ = write!(conn, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        port
    }

    /// **Native Stash: an allowed plain-http Stash server proves itself** — with and without a
    /// password. The identity check asks through the Stash adapter, as the sign-in did, rather
    /// than asking the server for a Jellyfin page it does not have (which read every Stash server
    /// on a home network as "not a Stash server").
    #[test]
    fn an_allowed_plain_http_stash_server_proves_itself() {
        let _g = nj_base::testlock::serial();
        let _store = crate::catalog::origin::StorePolicyForTest::new();
        let _session = crate::catalog::session::TempSession::new("stash-plain");
        /// Turns the Stash backend back off however the test ends.
        struct StashOn;
        impl Drop for StashOn {
            fn drop(&mut self) { crate::stash::set_active_for_test(false); }
        }
        crate::stash::set_active_for_test(true);
        let _stash = StashOn;
        for with_password in [false, true] {
            crate::catalog::reset_servers_for_test();
            crate::catalog::grant::reset_for_test();
            super::super::store::forget_everything();
            PROVED.lock().unwrap().clear();
            let server = Origin::parse_server(&format!("http://127.0.0.1:{}", stash_server(with_password))).unwrap();
            // The id the sign-in records: what the adapter's probe answered.
            let id = super::super::ids::normalize(&super::super::auth::probe(&server, "cid").expect("the sign-in's probe sees Stash").id);
            assert_eq!(admit(&server, &id).err(), Some(AuthError::NeedsConsent), "not allowed yet");
            super::super::store::set_plaintext(&id, "Stash", &server, true);
            assert_eq!(admit(&server, &id), Ok(()), "with_password={with_password}: the allowed Stash server answers as itself");
            assert_eq!(verify(&server, &"b".repeat(32)).err(), Some(AuthError::NotJellyfin), "a different id is still refused");
            withdraw(&id);
        }
        super::super::store::forget_everything();
        crate::catalog::grant::reset_for_test();
        PROVED.lock().unwrap().clear();
    }
}
