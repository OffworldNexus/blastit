//! The dev reload policy, tested on real report sockets and real files. Nothing
//! here is a mock: a view's end is a socket the test keeps open or closes, and
//! its batches are written by the view's own [`Reporter`].
//!
//! The hot rule (`ADR-0018` point 6) is the policy's: a window of hot files refreshes
//! the views that hold them, and anything else reloads every view. The skip rule is
//! the path classifiers': names apply below the app root, and only the environment
//! names apply outside it.

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blastit_sys::fanotify::{Event, Readout};
use blastit_testkit::scratch::Scratch;
use blastit_view::loaded::{MAX_BATCH_BYTES, Reporter};

use super::config::{ReloadConfig, is_cached, is_skipped};
use super::reload::Effect;
use super::watch::Policy;
use super::{Class, EndId, report_socket};

/// Two real files of this crate, absolute and different.
const LIB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

fn policy() -> Policy {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = root.join("Blastfile");
    Policy::new(ReloadConfig::new(root, manifest, "ext4".to_owned()))
}

/// Registers one worker's report end as `source`, and returns the view's own
/// writer with the end's id and descriptor. The caller keeps the writer alive:
/// dropping it is a view that is gone.
fn view(policy: &mut Policy, source: u16) -> (Reporter, EndId, RawFd) {
    let (read, write) = report_socket().expect("a report socket pair");
    let fd = read.as_raw_fd();
    let end = policy
        .reports()
        .register(OwnedFd::from(read), source, Class::Loaded, false);
    let reporter = Reporter::new(write, source).expect("a non-blocking writer");
    (reporter, end, fd)
}

/// The end holds `path` as `class`, as an absorbed batch would make it.
fn hold(policy: &mut Policy, end: EndId, class: Class, path: &str) {
    let absorbed = policy
        .reports()
        .absorb(end, class, false, &[PathBuf::from(path)], false, 64);
    assert!(absorbed.dropped.is_empty(), "{absorbed:?}");
}

/// Reads the one datagram queued on `fd` and applies it, as the supervisor's
/// poll loop does.
fn deliver(policy: &mut Policy, fd: RawFd) {
    let mut buffer = [0u8; MAX_BATCH_BYTES];
    let read = policy
        .reports()
        .recv(fd, &mut buffer)
        .expect("a queued datagram");
    policy.on_datagram(fd, &buffer[..read], Instant::now());
}

/// A save to `path` at `now`.
fn save(policy: &mut Policy, path: &str, now: Instant) {
    policy.note_change(Path::new(path), now);
}

/// The window's effects, once the quiet window has passed.
fn due(policy: &mut Policy, now: Instant) -> Vec<Effect> {
    policy.tick(now + Duration::from_secs(1))
}

/// A `.py` created in a marked directory is no change for a boot whose app loaded, and the one
/// change a boot whose app did not import waits for (#679).
#[test]
fn a_new_python_module_is_a_change_only_once_the_boot_has_no_app() {
    let scratch = Scratch::private(&std::env::temp_dir(), "unit-new-module", "policy");
    let dir = scratch.path().to_path_buf();
    let module = dir.join("helper.py");
    std::fs::write(&module, "VALUE = 2\n").expect("the new module");
    let mut policy = Policy::new(ReloadConfig::new(
        dir.clone(),
        dir.join("Blastfile"),
        "ext4".to_owned(),
    ));
    // The boot's marking pass marks the root, so the create is delivered for it.
    assert!(!policy.pending_dirs().is_empty());
    let created = Event {
        mask: libc::FAN_CREATE,
        dir: dir.clone(),
        name: b"helper.py".to_vec(),
    };
    let readout = Readout {
        events: 1,
        overflow: false,
        skipped: 0,
    };
    let now = Instant::now();
    policy.observe(std::slice::from_ref(&created), readout, now);
    assert!(
        !policy.union().contains_key(&module),
        "a working app's new module is not a tracked change"
    );
    policy.watch_new_python_modules();
    let readout = Readout {
        events: 1,
        overflow: false,
        skipped: 0,
    };
    policy.observe(std::slice::from_ref(&created), readout, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(fire)] if fire.files == [module.clone()]),
        "{effects:?}"
    );
}

#[test]
fn a_window_of_hot_files_only_refreshes_the_views_that_hold_them() {
    let mut policy = policy();
    let now = Instant::now();
    let (_view, end, _) = view(&mut policy, 0);
    hold(&mut policy, end, Class::Hot, LIB);
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Hot { files, sources }]
            if files == &[PathBuf::from(LIB)] && sources == &[0]),
        "{effects:?}"
    );
}

#[test]
fn a_cold_file_in_the_same_window_fires_the_all_views_reload() {
    let mut policy = policy();
    let now = Instant::now();
    let (_hot, hot, _) = view(&mut policy, 0);
    let (_cold, cold, _) = view(&mut policy, 1);
    hold(&mut policy, hot, Class::Hot, LIB);
    hold(&mut policy, cold, Class::Loaded, MANIFEST);
    save(&mut policy, LIB, now);
    save(&mut policy, MANIFEST, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files.len() == 2),
        "{effects:?}"
    );
}

#[test]
fn a_path_held_hot_by_one_view_and_loaded_by_another_reloads_every_view() {
    let mut policy = policy();
    let now = Instant::now();
    let (_hot, hot, _) = view(&mut policy, 0);
    let (_loaded, loaded, _) = view(&mut policy, 1);
    hold(&mut policy, hot, Class::Hot, LIB);
    hold(&mut policy, loaded, Class::Loaded, LIB);
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(LIB)]),
        "{effects:?}"
    );
}

#[test]
fn a_hot_view_whose_end_is_gone_turns_its_window_into_the_all_views_reload() {
    let mut policy = policy();
    let now = Instant::now();
    let (gone, end, _) = view(&mut policy, 0);
    hold(&mut policy, end, Class::Hot, LIB);
    drop(gone);
    // The notice cannot be delivered, and the write says so.
    let notified = policy.reports().notify_hot(&[PathBuf::from(LIB)]);
    assert!(notified.failed, "{notified:?}");
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(LIB)]),
        "{effects:?}"
    );
}

/// A hot file whose only holder exited cleanly: its end is revoked, so the
/// notice reaches nobody and is not refused either. The window is then no
/// effect at all: no `reason=hot` line naming no view, and no reload.
#[test]
fn a_hot_window_whose_holders_all_left_cleanly_is_no_effect() {
    let mut policy = policy();
    let now = Instant::now();
    let (gone, end, _) = view(&mut policy, 0);
    hold(&mut policy, end, Class::Hot, LIB);
    policy.reports().revoke(end);
    drop(gone);
    let notified = policy.reports().notify_hot(&[PathBuf::from(LIB)]);
    assert!(
        !notified.failed && notified.sources.is_empty(),
        "{notified:?}"
    );
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(policy.next_deadline(), None, "the window closed");
    // The skipped window leaked nothing: a later holder of the same file gets
    // exactly its own hot effect, with no trace of the first window.
    let (_second, second, _) = view(&mut policy, 1);
    hold(&mut policy, second, Class::Hot, LIB);
    save(&mut policy, LIB, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Hot { files, sources }]
            if files == &[PathBuf::from(LIB)] && sources == &[1]),
        "{effects:?}"
    );
}

/// Two workers of one route (one source) each report a file: both files are in
/// the union and in their own worker's set, and a save of the second worker's
/// file fires a reload. Before per-worker ends, the second registration closed
/// the first worker's end, so its file was never tracked (bug #325).
#[test]
fn two_workers_of_one_route_each_keep_their_own_files() {
    let mut policy = policy();
    let now = Instant::now();
    let (mut first, first_end, first_fd) = view(&mut policy, 3);
    let (mut second, second_end, second_fd) = view(&mut policy, 3);
    assert_ne!(first_end, second_end);
    first.send(true, &[LIB.to_owned()]);
    second.send(true, &[MANIFEST.to_owned()]);
    deliver(&mut policy, first_fd);
    deliver(&mut policy, second_fd);
    assert_eq!(policy.reports().set_of(first_end), vec![PathBuf::from(LIB)]);
    assert_eq!(
        policy.reports().set_of(second_end),
        vec![PathBuf::from(MANIFEST)]
    );
    assert!(policy.union().contains_key(Path::new(LIB)));
    assert!(policy.union().contains_key(Path::new(MANIFEST)));
    save(&mut policy, MANIFEST, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(MANIFEST)]),
        "{effects:?}"
    );
}

/// Revoking one worker's end removes that end and its set, and nothing of its
/// sibling's: the sibling keeps its descriptor, its set and its reload.
#[test]
fn revoking_one_worker_leaves_its_siblings_end_and_set_intact() {
    let mut policy = policy();
    let now = Instant::now();
    let (mut first, first_end, first_fd) = view(&mut policy, 3);
    let (mut second, second_end, second_fd) = view(&mut policy, 3);
    first.send(true, &[LIB.to_owned()]);
    second.send(true, &[MANIFEST.to_owned()]);
    deliver(&mut policy, first_fd);
    deliver(&mut policy, second_fd);
    policy.reports().revoke(first_end);
    assert!(policy.reports().set_of(first_end).is_empty());
    assert_eq!(
        policy.reports().set_of(second_end),
        vec![PathBuf::from(MANIFEST)]
    );
    assert_eq!(
        policy.reports().sources().collect::<Vec<_>>(),
        vec![second_fd]
    );
    save(&mut policy, MANIFEST, now);
    let effects = due(&mut policy, now);
    assert!(
        matches!(effects.as_slice(), [Effect::Reload(reload)] if reload.files == [PathBuf::from(MANIFEST)]),
        "{effects:?}"
    );
}

/// An id is never reused: once its end is closed, revoking it again must not
/// remove a later end, whatever descriptor number that end got.
///
/// The kernel may hand the closed end's number to the next socket, and the
/// table is keyed by descriptor, so the id is what keeps a stale revoke from
/// reaching that later end. Forcing the number to come back is not possible
/// here: this test binary runs in parallel, and the only way to choose a
/// descriptor number is to close or `dup2` over one another test may own.
#[test]
fn a_stale_end_id_never_removes_a_later_end() {
    let mut policy = policy();
    let (first, first_end, _first_fd) = view(&mut policy, 3);
    policy.reports().revoke(first_end);
    drop(first);
    let (mut second, second_end, second_fd) = view(&mut policy, 3);
    policy.reports().revoke(first_end);
    assert_ne!(first_end, second_end);
    assert_eq!(
        policy.reports().sources().collect::<Vec<_>>(),
        vec![second_fd]
    );
    second.send(true, &[MANIFEST.to_owned()]);
    deliver(&mut policy, second_fd);
    assert_eq!(
        policy.reports().set_of(second_end),
        vec![PathBuf::from(MANIFEST)]
    );
}

/// A route with two workers that both hold one hot file is notified as one
/// source, not once per worker.
#[test]
fn a_route_with_two_workers_holding_one_hot_file_is_notified_once() {
    let mut policy = policy();
    let (_first, first_end, _) = view(&mut policy, 3);
    let (_second, second_end, _) = view(&mut policy, 3);
    hold(&mut policy, first_end, Class::Hot, LIB);
    hold(&mut policy, second_end, Class::Hot, LIB);
    let notified = policy.reports().notify_hot(&[PathBuf::from(LIB)]);
    assert!(!notified.failed, "{notified:?}");
    assert_eq!(notified.sources, vec![3]);
}

#[test]
fn out_of_root_paths_skip_only_environment_directories() {
    let root = Path::new("/srv/app");
    // Below the root the project's own names apply: its build output is skipped.
    assert!(is_skipped(root, Path::new("/srv/app/target/debug/x")));
    assert!(is_cached(Path::new("/srv/app/dist/client/x.js"), root));
    // Outside it, an ancestor named like a build or cache directory is not the
    // project's: a monorepo package's `dist/` is watched.
    assert!(!is_skipped(
        root,
        Path::new("/home/u/target/packages/ui/src/x.ts")
    ));
    assert!(!is_cached(Path::new("/home/u/packages/ui/dist/x.js"), root));
    // An environment outside the root is still skipped.
    assert!(is_skipped(
        root,
        Path::new("/home/u/packages/ui/node_modules/dep/index.js")
    ));
    assert!(is_skipped(
        root,
        Path::new("/home/u/venvs/x/.venv/lib/m.py")
    ));
}
