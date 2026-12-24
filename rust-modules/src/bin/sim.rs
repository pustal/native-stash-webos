//! `nativestash-sim` — the desktop UI simulator.
//!
//! The same application core the television runs, linked against a desktop SDL2 and desktop GL
//! instead of LG's. It draws the real interface, against a real Plex Media Server, on a laptop.
//!
//! **What it is for.** The television serializes the entire dev loop: one set, one app instance,
//! and two `tests/run.py` jobs kill each other's app. That makes every UI change a queue. Several
//! simulators can run at once — each with its own instance root (`NJ_RUNTIME_DIR`), so each
//! has its own trigger namespace, its own remote FIFO and its own event log — which is what lets
//! independent UI and data-layer work proceed in parallel.
//!
//! **What it is NOT.** There is no video. The 29-symbol media seam does not exist off-device, and
//! `player::ffi_host`'s `HostSink` reports the same "no video path" failure a television with no
//! usable ACB binding reports, so Play lands on the app's real failure read-out. Nor is it a substitute
//! for the device on anything the GPU decides: the `--fps` gates are calibrated to the SM9000's
//! Mali, and text rasterization here goes through a different FreeType. A green run on this binary
//! is evidence about a Mac. Layout, focus, navigation, and every byte of the Plex data layer are
//! the parts that do transfer — and they are most of the UI work.
//!
//! Usage:
//!   nativestash-sim [pms-host] [pms-port]
//! Environment:
//!   NJ_PMS_HOST / NJ_PMS_PORT   server to talk to (argv wins)
//!   NJ_RUNTIME_DIR                     this instance's trigger/FIFO/log root
//!   NJ_APP_DIR                         where appfont*.ttf and the icons live (repo `pkg/`)

use nativestash_modules::port::nj_run;
use std::ffi::CString;
use std::os::raw::c_int;

/// Defaults chosen to fail loudly rather than silently talk to the wrong thing.
const DEFAULT_PORT: u16 = 32400;

fn main() {
    // SIGPIPE needs no handling here, unlike `src/main.c:105`: that file installs `SIG_IGN` by hand
    // precisely because a C `main` skips Rust's `std::rt::init`. This IS a Rust main, so std has
    // already done it, and the first PMS socket closed mid-write cannot kill the process.

    let mut args = std::env::args().skip(1);
    let host = args
        .next()
        .or_else(|| std::env::var("NJ_PMS_HOST").ok())
        .unwrap_or_default();
    if host == "--write-synthetic-initial" {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let result = (|| -> Result<(), &'static str> {
            let path = args.next().ok_or("missing output path")?;
            let seed = args.next().and_then(|value| value.parse::<u32>().ok()).ok_or("invalid seed")?;
            let port = args.next().and_then(|value| value.parse::<u16>().ok()).ok_or("invalid port")?;
            let settings = match args.next() {
                None => None,
                Some(value) if value == "flow12" => Some(value),
                Some(value) if value.starts_with("settings=") =>
                    Some(value.trim_start_matches("settings=").to_string()),
                Some(_) => return Err("unsupported synthetic initial argument"),
            };
            if args.next().is_some() { return Err("unexpected argument"); }
            let encoded = nativestash_modules::synthetic_home_initial(seed,port,settings)?;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
                .open(path).map_err(|_| "cannot create initial input file")?;
            file.write_all(encoded.as_bytes()).map_err(|_| "cannot write initial input file")
        })();
        if let Err(reason) = result { eprintln!("synthetic initial input: {reason}"); nj_base::process::exit_now(2); }
        return;
    }
    let port: u16 = args
        .next()
        .or_else(|| std::env::var("NJ_PMS_PORT").ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);

    // No host is not an error — it is what a person who was SENT this app has. The boot host is
    // only ever consulted by paths that already hold credentials (a stored Jellyfin session or a
    // harness-injected server); with neither, `nj_run` opens `JfLoginScreen`, exactly as on a
    // television out of the box.
    //
    // The dev loop keeps its loud failure where it belongs: the Makefile's `SIM_PRE` refuses to
    // launch when `SIM_PMS` is empty, so `make sim-run` still says "no PMS host" rather than
    // silently booting a sign-in screen at somebody expecting Home.
    if host.is_empty() {
        eprintln!(
            "nativestash-sim: no catalog host given — starting Jellyfin sign-in.\n\
             (pass one as `nativestash-sim <numeric-ip> [port]`, or set NJ_PMS_HOST, to boot\n\
             straight at a known server. It must be a NUMERIC IP: stream.rs speaks HTTP/1.1 over a\n\
             raw socket with no DNS resolver, on the desktop exactly as on the television.)"
        );
    }

    // The instance root must exist before anything writes into it, and the event log is truncated
    // per launch — `src/main.c` does the same on the television, and `tests/run.py` relies on the
    // log starting empty to date its first line.
    let root = nativestash_modules::sim_runtime_dir();
    if let Err(e) = std::fs::create_dir_all(&root) {
        eprintln!(
            "nativestash-sim: cannot create runtime dir {}: {e}",
            root.display()
        );
        nj_base::process::exit_now(1);
    }
    let events = nativestash_modules::sim_events_log();
    // The banner is the FIRST line of the log, so a log read from the middle, tailed, or pasted
    // into an issue still declares what produced it. Every heartbeat additionally carries `sim=1`
    // (see `app.rs`'s SIM_TAG) — one marker at the top is easy to scroll past.
    let banner = "sim: THIS IS THE DESKTOP SIMULATOR, not a television. No video pipeline; \
                  frame rates here describe this Mac's GPU and must never be read as an fps gate.\n";
    if let Err(e) = std::fs::write(&events, banner) {
        eprintln!("nativestash-sim: cannot truncate {}: {e}", events.display());
        nj_base::process::exit_now(1);
    }

    eprintln!(
        "nativestash-sim: pms={host}:{port} runtime={} log={}",
        root.display(),
        events.display()
    );

    let c_host = CString::new(host).unwrap_or_else(|_| {
        eprintln!("nativestash-sim: host contains a NUL byte");
        nj_base::process::exit_now(2)
    });

    // `as c_int` directly — an intermediate i16 would wrap every port above 32767.
    let rc = nj_run(c_host.as_ptr(), port as c_int);
    nj_base::process::exit_now(rc)
}

