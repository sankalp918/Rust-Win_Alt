//! Integration tests for the filesystem layer, run against a temp directory.

use fx_core::entry::EntryKind;
use fx_fs::copy::{transfer, Progress, TransferMode};
use fx_fs::lister::{ListMessage, Lister};
use fx_fs::ops::{create_dir, rename, OpError};
use fx_fs::size::dir_size;
use fx_fs::{list_dir, read_entry, CancelToken};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

fn touch(p: &Path, bytes: usize) {
    fs::write(p, vec![b'x'; bytes]).unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn read_entry_reports_kind_size_hidden_and_symlinks() {
    let t = tempfile::tempdir().unwrap();
    touch(&t.path().join("a.txt"), 5);
    touch(&t.path().join(".hidden"), 1);
    fs::create_dir(t.path().join("sub")).unwrap();
    let a = read_entry(&t.path().join("a.txt")).unwrap();
    assert_eq!(a.kind, EntryKind::File);
    assert_eq!(a.size, 5);
    assert!(a.modified.is_some());
    assert!(!a.hidden);
    // A leading dot hides a file on Unix; on Windows "hidden" is a file
    // attribute, which a plain write does not set.
    let dot_hidden = read_entry(&t.path().join(".hidden")).unwrap().hidden;
    assert_eq!(dot_hidden, cfg!(not(windows)));
    assert_eq!(
        read_entry(&t.path().join("sub")).unwrap().kind,
        EntryKind::Dir
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.path().join("a.txt"), t.path().join("link")).unwrap();
        assert_eq!(
            read_entry(&t.path().join("link")).unwrap().kind,
            EntryKind::Symlink
        );
    }
}

#[test]
fn list_dir_streams_in_batches_and_can_be_cancelled() {
    let t = tempfile::tempdir().unwrap();
    for i in 0..300 {
        touch(&t.path().join(format!("f{i:03}")), 1);
    }
    let mut batches: Vec<usize> = Vec::new();
    list_dir(t.path(), &CancelToken::new(), |b| {
        batches.push(b.len());
        true
    })
    .unwrap();
    assert_eq!(batches.iter().sum::<usize>(), 300);
    assert_eq!(
        batches[0],
        fx_fs::FIRST_BATCH,
        "a small first batch gets pixels on screen fast"
    );

    let token = CancelToken::new();
    let mut seen = 0;
    list_dir(t.path(), &token, |b| {
        seen += b.len();
        token.cancel();
        true
    })
    .unwrap();
    assert_eq!(seen, fx_fs::FIRST_BATCH, "cancelled after the first batch");

    let mut stopped = 0;
    list_dir(t.path(), &CancelToken::new(), |b| {
        stopped += b.len();
        false
    })
    .unwrap();
    assert_eq!(
        stopped,
        fx_fs::FIRST_BATCH,
        "sink returning false stops the walk"
    );
}

#[test]
fn lister_thread_tags_messages_with_a_generation() {
    let t = tempfile::tempdir().unwrap();
    for i in 0..10 {
        touch(&t.path().join(format!("f{i}")), 1);
    }
    let (tx, rx) = mpsc::channel();
    let mut lister = Lister::new(tx, || {});
    let g1 = lister.start(t.path().to_path_buf());
    let g2 = lister.start(t.path().to_path_buf());
    assert!(g2 > g1);
    let mut got_done_for_g2 = false;
    let mut entries_g2 = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline && !got_done_for_g2 {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(ListMessage::Batch {
                generation,
                entries,
            }) if generation == g2 => entries_g2 += entries.len(),
            Ok(ListMessage::Done { generation }) if generation == g2 => got_done_for_g2 = true,
            Ok(ListMessage::Error {
                generation,
                message,
            }) if generation == g2 => panic!("{message}"),
            Ok(_) => {} // stale generation, ignored like the UI does
            Err(_) => {}
        }
    }
    assert!(got_done_for_g2);
    assert_eq!(entries_g2, 10);
    let g3 = lister.start(PathBuf::from("/definitely/not/here"));
    let err = (0..50).find_map(|_| match rx.recv_timeout(Duration::from_millis(100)) {
        Ok(ListMessage::Error {
            generation,
            message,
        }) if generation == g3 => Some(message),
        _ => None,
    });
    assert!(err.is_some(), "missing directory reports an error");
}

#[test]
fn create_dir_and_rename_validate_names_and_refuse_overwrite() {
    let t = tempfile::tempdir().unwrap();
    let made = create_dir(t.path(), "New folder").unwrap();
    assert!(made.is_dir());
    assert_eq!(create_dir(t.path(), "New folder"), Err(OpError::Exists));
    assert!(matches!(
        create_dir(t.path(), "bad/name"),
        Err(OpError::InvalidName(_))
    ));
    assert!(matches!(
        create_dir(t.path(), "CON"),
        Err(OpError::InvalidName(_))
    ));

    touch(&t.path().join("a.txt"), 1);
    touch(&t.path().join("b.txt"), 1);
    assert_eq!(
        rename(&t.path().join("a.txt"), "b.txt"),
        Err(OpError::Exists)
    );
    assert!(matches!(
        rename(&t.path().join("a.txt"), "../escape"),
        Err(OpError::InvalidName(_))
    ));
    let renamed = rename(&t.path().join("a.txt"), "c.txt").unwrap();
    assert_eq!(renamed, t.path().join("c.txt"));
    assert_eq!(names(t.path()), vec!["New folder", "b.txt", "c.txt"]);
    assert_eq!(
        rename(&t.path().join("c.txt"), "c.txt"),
        Ok(t.path().join("c.txt")),
        "same name is a no-op"
    );
}

fn drain(rx: &mpsc::Receiver<Progress>) -> Vec<Progress> {
    rx.try_iter().collect()
}

#[test]
fn copy_file_is_staged_atomic_and_reports_progress() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dst = t.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    touch(&src.join("big.bin"), 3 * 1024 * 1024 + 17);
    let (tx, rx) = mpsc::channel();
    transfer(
        &[src.join("big.bin")],
        &dst,
        TransferMode::Copy,
        &CancelToken::new(),
        &tx,
    )
    .unwrap();
    assert_eq!(
        fs::read(dst.join("big.bin")).unwrap().len(),
        3 * 1024 * 1024 + 17
    );
    assert_eq!(names(&dst), vec!["big.bin"], "no staging file left behind");
    let p = drain(&rx);
    let last = p.last().unwrap();
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(last.bytes_total, 3 * 1024 * 1024 + 17);
    assert!(
        p.len() >= 2,
        "progress is reported more than once for a multi-MB file"
    );

    // Existing destination is refused and left untouched.
    fs::write(dst.join("big.bin"), b"keep me").unwrap();
    let err = transfer(
        &[src.join("big.bin")],
        &dst,
        TransferMode::Copy,
        &CancelToken::new(),
        &tx,
    )
    .unwrap_err();
    assert_eq!(err, OpError::Exists);
    assert_eq!(fs::read(dst.join("big.bin")).unwrap(), b"keep me");
}

#[test]
fn cancelled_copy_leaves_no_partial_file() {
    let t = tempfile::tempdir().unwrap();
    let dst = t.path().join("dst");
    fs::create_dir_all(&dst).unwrap();
    touch(&t.path().join("big.bin"), 8 * 1024 * 1024);
    let token = CancelToken::new();
    let (tx, rx) = mpsc::channel::<Progress>();
    let t2 = token.clone();
    let watcher = std::thread::spawn(move || {
        // Cancel as soon as the first byte moves.
        for p in rx.iter() {
            if p.bytes_done > 0 {
                t2.cancel();
                break;
            }
        }
    });
    let err = transfer(
        &[t.path().join("big.bin")],
        &dst,
        TransferMode::Copy,
        &token,
        &tx,
    )
    .unwrap_err();
    drop(tx);
    watcher.join().unwrap();
    assert_eq!(err, OpError::Cancelled);
    assert!(
        names(&dst).is_empty(),
        "destination is clean after cancel: {:?}",
        names(&dst)
    );
}

#[test]
fn copy_directory_recurses_and_skips_symlinks() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("tree");
    fs::create_dir_all(src.join("a/b")).unwrap();
    touch(&src.join("a/one.txt"), 10);
    touch(&src.join("a/b/two.txt"), 20);
    touch(&t.path().join("outside.txt"), 1);
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.path().join("outside.txt"), src.join("a/link")).unwrap();
    let dst = t.path().join("dst");
    fs::create_dir_all(&dst).unwrap();
    let (tx, rx) = mpsc::channel();
    transfer(
        std::slice::from_ref(&src),
        &dst,
        TransferMode::Copy,
        &CancelToken::new(),
        &tx,
    )
    .unwrap();
    assert_eq!(fs::read(dst.join("tree/a/one.txt")).unwrap().len(), 10);
    assert_eq!(fs::read(dst.join("tree/a/b/two.txt")).unwrap().len(), 20);
    assert!(
        !dst.join("tree/a/link").exists(),
        "symlinks are not copied or followed"
    );
    let last = drain(&rx).pop().unwrap();
    assert_eq!(last.bytes_total, 30);
    #[cfg(unix)]
    assert_eq!(last.skipped, 1);

    // Copying a folder into itself or its own child is refused before anything is written.
    let err = transfer(
        std::slice::from_ref(&src),
        &src.join("a"),
        TransferMode::Copy,
        &CancelToken::new(),
        &tx,
    )
    .unwrap_err();
    assert_eq!(err, OpError::IntoItself);
    assert!(!src.join("a/tree").exists());
}

#[test]
fn move_renames_when_possible_and_falls_back_to_copy_then_delete() {
    let t = tempfile::tempdir().unwrap();
    let dst = t.path().join("dst");
    fs::create_dir_all(&dst).unwrap();
    touch(&t.path().join("m.txt"), 7);
    let (tx, _rx) = mpsc::channel();
    transfer(
        &[t.path().join("m.txt")],
        &dst,
        TransferMode::Move,
        &CancelToken::new(),
        &tx,
    )
    .unwrap();
    assert!(!t.path().join("m.txt").exists());
    assert_eq!(fs::read(dst.join("m.txt")).unwrap().len(), 7);

    // Force the cross-device path.
    let tree = t.path().join("tree");
    fs::create_dir_all(tree.join("x")).unwrap();
    touch(&tree.join("x/f"), 3);
    fx_fs::copy::transfer_with_options(
        std::slice::from_ref(&tree),
        &dst,
        TransferMode::Move,
        &CancelToken::new(),
        &tx,
        fx_fs::copy::Options {
            force_copy_on_move: true,
        },
    )
    .unwrap();
    assert!(
        !tree.exists(),
        "source removed only after the copy succeeded"
    );
    assert_eq!(fs::read(dst.join("tree/x/f")).unwrap().len(), 3);

    // Moving onto an existing name is refused and the source is kept.
    touch(&t.path().join("m.txt"), 1);
    assert_eq!(
        transfer(
            &[t.path().join("m.txt")],
            &dst,
            TransferMode::Move,
            &CancelToken::new(),
            &tx
        ),
        Err(OpError::Exists)
    );
    assert!(t.path().join("m.txt").exists());
}

#[test]
fn dir_size_sums_files_without_following_symlinks() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("d/e")).unwrap();
    touch(&t.path().join("d/a"), 100);
    touch(&t.path().join("d/e/b"), 50);
    touch(&t.path().join("huge_outside"), 10_000);
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.path().join("huge_outside"), t.path().join("d/link")).unwrap();
    assert_eq!(
        dir_size(&t.path().join("d"), &CancelToken::new()).bytes,
        150
    );
    let token = CancelToken::new();
    token.cancel();
    assert!(dir_size(&t.path().join("d"), &token).cancelled);
}

#[cfg(unix)]
#[test]
fn trash_moves_into_freedesktop_trash_with_info_file() {
    let t = tempfile::tempdir().unwrap();
    let data_home = t.path().join("xdg");
    touch(&t.path().join("doomed.txt"), 4);
    fx_fs::trash::trash_with_data_home(&t.path().join("doomed.txt"), &data_home).unwrap();
    assert!(!t.path().join("doomed.txt").exists());
    assert_eq!(names(&data_home.join("Trash/files")), vec!["doomed.txt"]);
    let info = fs::read_to_string(data_home.join("Trash/info/doomed.txt.trashinfo")).unwrap();
    assert!(info.starts_with("[Trash Info]\n"));
    assert!(info.contains("Path="));
    assert!(info.contains("DeletionDate="));
    // A second file with the same name gets a unique slot.
    touch(&t.path().join("doomed.txt"), 4);
    fx_fs::trash::trash_with_data_home(&t.path().join("doomed.txt"), &data_home).unwrap();
    assert_eq!(names(&data_home.join("Trash/files")).len(), 2);
}

#[test]
fn places_and_drives_do_not_panic() {
    let drives = fx_fs::places::drives();
    assert!(!drives.is_empty());
    let _ = fx_fs::places::quick_access();
}
