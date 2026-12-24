//! `/tmp/nativestash-restart`, written while the app runs: restart it in place, exactly as the
//! Language page's *Restart now* does (`tv::home::request_restart`). For verifying the restart on
//! the television without driving the UI. The file is removed when seen, so it fires once and a
//! restarted boot does not find it again. The trigger directory is a shared sticky `/tmp`, and the
//! app runs as its own uid, so a file written by another user (root over ssh) cannot be removed;
//! such a trigger is logged and IGNORED rather than restarting forever. The watcher stops at the
//! first trigger it sees, so a `chown` after an IGNORED line does nothing in that run: write the
//! file as the app's uid, or write and `chown` it elsewhere and `mv` it into place. After an
//! IGNORED line, `rm` the file, relaunch the app and write it again.
//!
//! A worker armed at boot polls the file once a second; the request is an atomic the run loop
//! already reads every frame, so the frame thread does no file I/O for it. Absent from shipping
//! builds with the rest of the trigger surface.
use std::time::Duration;

const POLL: Duration = Duration::from_secs(1);

/// Called once from `app::boot`.
pub(crate) fn arm_at_boot() {
    if nj_base::task::spawn("restart-watch", watch).is_none() {
        nj_base::eventlog::log("restart-watch IGNORED — the worker thread could not start");
    }
}

fn watch() {
    loop {
        std::thread::sleep(POLL);
        if nj_base::devtrig::flag("restart") {
            if consumed(std::fs::remove_file(nj_base::devtrig::path("restart"))) {
                nj_base::eventlog::log("restart: requested by /tmp/nativestash-restart");
                nj_platform::tv::home::request_restart();
            }
            return;
        }
    }
}

/// Did removing the trigger succeed, so the restarted boot cannot find it again? A trigger the
/// app cannot remove would restart it forever, so it restarts nothing.
fn consumed(removed: std::io::Result<()>) -> bool {
    match removed {
        Ok(()) => true,
        Err(e) => {
            nj_base::eventlog::log(&format!("restart-watch IGNORED — cannot remove the trigger ({e})"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_trigger_that_cannot_be_removed_restarts_nothing() {
        assert!(super::consumed(Ok(())));
        assert!(!super::consumed(Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))),
            "the restarted image would find it again and restart forever");
    }
}
