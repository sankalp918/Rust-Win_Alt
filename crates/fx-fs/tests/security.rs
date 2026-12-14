//! Adversarial tests: crafted names, planted symlinks, races and load.

use fx_fs::copy::{transfer, TransferMode};
use fx_fs::ops::OpError;
use fx_fs::{list_dir, CancelToken};
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;

fn touch(p: &Path, bytes: &[u8]) {
    fs::write(p, bytes).unwrap();
}

/// Two copies racing for the same destination name must end with exactly one
/// winner and a destination holding one source in full, never a blend or a
/// silently replaced file.
#[test]
fn concurrent_copies_to_one_name_have_exactly_one_winner() {
    let t = tempfile::tempdir().unwrap();
    let dest = t.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let mut sources = Vec::new();
    for i in 0..8u8 {
        let d = t.path().join(format!("src{i}"));
        fs::create_dir(&d).unwrap();
        touch(&d.join("same.bin"), &vec![b'a' + i; 300_000]);
        sources.push(d.join("same.bin"));
    }
    for round in 0..10 {
        let _ = fs::remove_file(dest.join("same.bin"));
        let results: Vec<Result<(), OpError>> = std::thread::scope(|s| {
            let handles: Vec<_> = sources
                .iter()
                .map(|src| {
                    let dest = dest.clone();
                    s.spawn(move || {
                        let (tx, _rx) = mpsc::channel();
                        transfer(
                            std::slice::from_ref(src),
                            &dest,
                            TransferMode::Copy,
                            &CancelToken::new(),
                            &tx,
                        )
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let winners = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(winners, 1, "round {round}: {results:?}");
        assert!(
            results
                .iter()
                .all(|r| matches!(r, Ok(()) | Err(OpError::Exists))),
            "round {round}: {results:?}"
        );
        let got = fs::read(dest.join("same.bin")).unwrap();
        assert_eq!(got.len(), 300_000);
        assert!(
            got.iter().all(|&b| b == got[0]),
            "round {round}: blended file"
        );
        let leftovers: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "same.bin")
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging files left behind: {leftovers:?}"
        );
    }
}

/// A copied file keeps rwx bits but never setuid/setgid/sticky, so copying a
/// privileged binary cannot mint a new privileged one.
#[cfg(unix)]
#[test]
fn copy_strips_setuid_setgid_and_sticky_bits() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("tool");
    touch(&src, b"#!/bin/sh\n");
    fs::set_permissions(&src, fs::Permissions::from_mode(0o6755)).unwrap();
    let dest = t.path().join("out");
    fs::create_dir(&dest).unwrap();
    let (tx, _rx) = mpsc::channel();
    transfer(
        std::slice::from_ref(&src),
        &dest,
        TransferMode::Copy,
        &CancelToken::new(),
        &tx,
    )
    .unwrap();
    let mode = fs::metadata(dest.join("tool"))
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o755, "got {mode:o}");
}

/// A dangling symlink planted where the trash would write its info file must
/// not be followed: the spec reserves the name with an exclusive create.
#[cfg(not(windows))]
#[test]
fn trash_does_not_follow_a_planted_info_symlink() {
    let t = tempfile::tempdir().unwrap();
    let data_home = t.path().join("xdg");
    let info = data_home.join("Trash/info");
    fs::create_dir_all(&info).unwrap();
    fs::create_dir_all(data_home.join("Trash/files")).unwrap();
    let planted_target = t.path().join("elsewhere").join("pwned");
    std::os::unix::fs::symlink(&planted_target, info.join("victim.txt.trashinfo")).unwrap();
    touch(&t.path().join("victim.txt"), b"v");

    fx_fs::trash::trash_with_data_home(&t.path().join("victim.txt"), &data_home).unwrap();

    assert!(
        !planted_target.exists(),
        "info file written through the symlink"
    );
    assert!(!t.path().join("victim.txt").exists());
    assert!(data_home.join("Trash/files/victim (2).txt").exists());
    assert!(info.join("victim (2).txt.trashinfo").is_file());
}

/// `open_path` hands the launcher an absolute path and nothing that could be
/// read as an option.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn open_path_passes_one_absolute_argument() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let log = t.path().join("args.log");
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display());
    touch(&bin.join("xdg-open"), script.as_bytes());
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(bin.join("xdg-open"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let rel_dir = t.path().join("-weird");
    fs::create_dir(&rel_dir).unwrap();
    touch(&rel_dir.join("-file.txt"), b"x");

    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let old_cwd = std::env::current_dir().unwrap();
    let joined =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&old_path)))
            .unwrap();
    std::env::set_var("PATH", &joined);
    std::env::set_current_dir(&rel_dir).unwrap();
    let result = fx_fs::open::open_path(Path::new("-file.txt"));
    std::env::set_current_dir(&old_cwd).unwrap();
    std::env::set_var("PATH", &old_path);
    result.unwrap();

    let mut args = String::new();
    for _ in 0..50 {
        if let Ok(s) = fs::read_to_string(&log) {
            if !s.is_empty() {
                args = s;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args.len(), 1, "exactly one argument, got {args:?}");
    assert!(Path::new(args[0]).is_absolute(), "got {args:?}");
    assert!(args[0].ends_with("-file.txt"));
}

/// 50 000 entries list in bounded time, in bounded batches, and cancel promptly.
#[test]
fn listing_fifty_thousand_entries_stays_fast() {
    let t = tempfile::tempdir().unwrap();
    for i in 0..50_000 {
        fs::File::create(t.path().join(format!("f{i:05}.dat"))).unwrap();
    }
    let started = Instant::now();
    let mut total = 0;
    let mut batches = 0;
    list_dir(t.path(), &CancelToken::new(), |b| {
        assert!(b.len() <= fx_fs::NEXT_BATCH);
        total += b.len();
        batches += 1;
        true
    })
    .unwrap();
    let took = started.elapsed();
    assert_eq!(total, 50_000);
    assert!(batches >= 25, "expected many batches, got {batches}");
    assert!(took.as_secs() < 10, "listing took {took:?}");

    let cancel = CancelToken::new();
    let mut seen = 0;
    list_dir(t.path(), &cancel, |b| {
        seen += b.len();
        cancel.cancel();
        true
    })
    .unwrap();
    assert!(seen <= fx_fs::FIRST_BATCH, "cancel ignored: {seen} entries");
}

/// A link that cannot be renamed into place is reported as left behind, not
/// as "copied"; links are never copied.
#[cfg(unix)]
#[test]
fn moving_a_link_without_rename_reports_it_was_left_in_place() {
    use fx_fs::copy::{transfer_with_options, Options};
    let t = tempfile::tempdir().unwrap();
    touch(&t.path().join("real.txt"), b"r");
    std::os::unix::fs::symlink(t.path().join("real.txt"), t.path().join("link")).unwrap();
    let dest = t.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let (tx, _rx) = mpsc::channel();
    let err = transfer_with_options(
        &[t.path().join("link")],
        &dest,
        TransferMode::Move,
        &CancelToken::new(),
        &tx,
        Options {
            force_copy_on_move: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, OpError::Unsupported(ref m) if m.contains("left in place")),
        "{err:?}"
    );
    assert!(
        fs::symlink_metadata(t.path().join("link")).is_ok(),
        "link must survive"
    );
    assert!(
        fs::symlink_metadata(dest.join("link")).is_err(),
        "nothing at destination"
    );
}
