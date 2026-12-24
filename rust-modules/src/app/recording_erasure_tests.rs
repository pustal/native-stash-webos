//! Real Session/Bridge erasure ACK and private files; unrelated host sweeps are substituted.
use super::*;
use crate::app::{bootstrap, recorder, run};
use crate::catalog::session::{self, Session};

#[test]
fn owned_recording_files_are_erased_after_quiescence_and_leftovers_are_acked() {
    let _serial = nj_base::testlock::serial();
    let mt = unsafe { nj_base::task::MainThread::assume() };
    for partial in [false, true] {
        let temp = session::TempSession::new(if partial {
            "recording-erase-partial"
        } else {
            "recording-erase"
        });
        temp.assert_only_target();
        let root = temp.path().parent().unwrap().to_path_buf();
        let outside = root.join("unrelated-recording");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), b"synthetic sentinel").unwrap();
        let recording = root.join("nativestash-recordings");
        let sink = crate::ui::rec::DirSink::create(&recording.join("latest")).unwrap();
        let initial = bootstrap::Initial::synthetic_home(17, 32517, None).unwrap();
        let mut rec = recorder::Recplay::recording_with_sink(&initial, Box::new(sink)).unwrap();
        rec.tick(0, 0.0); // deliberately still buffered when the confirmed command arrives
        std::os::unix::fs::symlink(&outside, recording.join("external-link")).unwrap();
        std::os::unix::fs::symlink(outside.join("sentinel"), root.join("nativestash-app-init"))
            .unwrap();
        std::fs::write(root.join("nativestash-recplay"), outside.to_str().unwrap()).unwrap();
        if partial {
            std::fs::create_dir(root.join("nativestash-rec")).unwrap();
            std::fs::write(
                root.join("nativestash-rec/keep"),
                b"unexpected control directory",
            )
            .unwrap();
        } else {
            std::fs::write(root.join("nativestash-rec"), b"").unwrap();
        }

        let mut bridge = Bridge::for_session_test(crate::auth::SessionInit::captured(Session {
            client_id: "synthetic-erasure".into(),
            ..Default::default()
        }));
        rec.arm_landgate(bridge.landgate());
        bridge.session_adapter =
            super::super::adapters::session::SessionAdapter::live_recording_resources_for_test(
                &mt,
                root.clone(),
            );
        let mut pages = Dispatcher::<AppHost>::new();
        assert!(run::request_local_erasure(
            &mut rec,
            &mut bridge,
            &mut pages
        ));
        assert!(matches!(rec, recorder::Recplay::Off));
        assert!(
            recording.exists(),
            "quiescence precedes the queued Session resource effect"
        );
        assert!(
            temp.path().exists(),
            "enqueue does not perform Session erasure"
        );
        pages.frame_with(
            &mut bridge,
            Tick::default(),
            Vec::new(),
            Vec::new(),
            &mut rec,
            false,
        );
        bridge.settle_session_io_for_test(&mut pages);
        assert_eq!(bridge.auth_read().0.phase, crate::auth::Phase::Deleted);
        assert_eq!(bridge.auth_read().0.delete_leftovers, usize::from(partial));
        assert!(bridge
            .take_reqs()
            .iter()
            .any(|req| matches!(req, LoopReq::LocalDataErased)));
        assert!(!nj_platform::tv::home::restart_requested(), "nothing restarts before the ACK is handled");
        run::finish_local_erasure(&bridge, &mut pages);
        assert!(nj_platform::tv::home::restart_requested() && nj_platform::tv::home::take_exit(),
            "the app starts again once the data is gone, leftovers or not");
        nj_platform::tv::home::restart_if_requested(); // no port here: spends the request
        pages.frame_with(
            &mut bridge,
            Tick::default(),
            Vec::new(),
            Vec::new(),
            &mut rec,
            false,
        );
        assert!(
            matches!(pages.top_arg(), Some(AppArg::Login)),
            "real completion handler returns to login despite leftovers"
        );
        assert!(!temp.path().exists());
        assert!(!recording.exists());
        assert!(std::fs::symlink_metadata(root.join("nativestash-app-init")).is_err());
        assert!(!root.join("nativestash-recplay").exists());
        assert_eq!(
            std::fs::read(outside.join("sentinel")).unwrap(),
            b"synthetic sentinel"
        );
        rec.tick(1, 0.016);
        rec.end_frame(&|| 0);
        assert!(!rec.finish(nj_machine::landgate::fixture_gate()));
        assert!(
            !recording.exists(),
            "subsequent frames and shutdown cannot recreate erased data"
        );
        assert_eq!(
            crate::ui::rec::erase_owned_artifacts(&root, crate::app::input::remove_or_prove_absent).len(),
            usize::from(partial),
            "missing files are idempotent; an unremoved control directory remains reported"
        );
        session::ProfilePublisher::new(&mt).publish(None, 0);
        crate::catalog::reset_servers_for_test();
    }
}

/// A credential that survives the clear keeps it retrying: no completion, so no restart.
#[test]
fn a_clear_that_did_not_land_neither_completes_nor_restarts() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = nj_base::testlock::serial();
    let mt = unsafe { nj_base::task::MainThread::assume() };
    let temp = session::TempSession::new("erase-incomplete");
    session::save(&Session { client_id: "synthetic-erasure".into(), account_token: "old".into(), ..Default::default() });
    let file = temp.path().to_path_buf();
    let dir = file.parent().unwrap().to_path_buf();
    let mode = |path: &std::path::Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    let mut bridge = Bridge::for_session_test(crate::auth::SessionInit::captured(Session {
        client_id: "synthetic-erasure".into(), ..Default::default() }));
    bridge.session_adapter =
        super::super::adapters::session::SessionAdapter::live_recording_resources_for_test(&mt, dir.clone());
    let mut pages = Dispatcher::<AppHost>::new();
    let mut rec = recorder::Recplay::Off;
    // Neither unlink (directory) nor neutralize (file) is permitted.
    mode(&file, 0o400);
    mode(&dir, 0o500);
    assert!(run::request_local_erasure(&mut rec, &mut bridge, &mut pages));
    for _ in 0..3 {
        pages.frame_with(&mut bridge, Tick::default(), Vec::new(), Vec::new(), &mut rec, false);
        nj_base::storage_worker::drain_for_test();
    }
    let completed = bridge.take_reqs().iter().any(|req| matches!(req, LoopReq::LocalDataErased));
    mode(&dir, 0o700);
    mode(&file, 0o600);
    assert!(file.exists(), "setup: the credential survived");
    assert!(!completed, "an incomplete clear must not report completion");
    assert!(!nj_platform::tv::home::restart_requested());
    session::ProfilePublisher::new(&mt).publish(None, 0);
    crate::catalog::reset_servers_for_test();
}

#[test]
fn replay_cannot_authorize_erasure_of_a_recording_target() {
    let _serial = nj_base::testlock::serial();
    let mt = unsafe { nj_base::task::MainThread::assume() };
    let temp = session::TempSession::new("replay-no-erasure");
    temp.assert_only_target();
    let before = std::fs::read(temp.path()).unwrap();
    let initial = bootstrap::Initial::synthetic_home(17, 32517, None).unwrap();
    let mut bridge = Bridge::controlled_home(|| 0, &initial, &mt, true);
    let mut pages = Dispatcher::<AppHost>::new();
    let mut rec = recorder::Recplay::Off;
    assert!(!run::request_local_erasure(
        &mut rec,
        &mut bridge,
        &mut pages
    ));
    assert!(std::fs::read(temp.path()).unwrap() == before);
    assert!(bridge.session.snapshot_init().pending_erase.is_none());
}
