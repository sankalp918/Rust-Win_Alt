//! Size tree scanning and subfolder search.

use fx_fs::search::{search, SearchHit, SEARCH_CAP};
use fx_fs::size::{size_tree, KEEP_PER_DIR};
use fx_fs::CancelToken;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

#[test]
fn size_tree_sums_bytes_per_folder_and_never_follows_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("a/one.bin"), 1000);
    write(&root.join("a/two.bin"), 500);
    write(&root.join("b/c/three.bin"), 300);
    write(&root.join("top.bin"), 7);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("a"), root.join("link_to_a")).unwrap();
        std::os::unix::fs::symlink(root.join("top.bin"), root.join("link_to_top")).unwrap();
    }
    let cancel = CancelToken::new();
    let seen = Arc::new(AtomicUsize::new(0));
    let s = seen.clone();
    let tree = size_tree(root, &cancel, move |_files, _bytes| {
        s.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(tree.bytes, 1807, "links contribute nothing");
    assert_eq!(tree.files, 4);
    assert!(tree.is_dir);
    let a = tree.children.iter().find(|c| c.name == "a").unwrap();
    assert_eq!(a.bytes, 1500);
    assert_eq!(a.files, 2);
    assert_eq!(a.path, root.join("a"));
    let b = tree.children.iter().find(|c| c.name == "b").unwrap();
    assert_eq!(b.bytes, 300);
    let c = b.children.iter().find(|c| c.name == "c").unwrap();
    assert_eq!(c.children.len(), 1);
    assert!(!c.children[0].is_dir);
    assert!(!tree.children.iter().any(|c| c.name.starts_with("link")));
    assert!(seen.load(Ordering::Relaxed) >= 1, "progress was reported");
}

#[test]
fn size_tree_folds_small_files_so_memory_stays_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..(KEEP_PER_DIR + 40) {
        write(&root.join(format!("f{i:04}.bin")), 10 + i);
    }
    let tree = size_tree(root, &CancelToken::new(), |_, _| {});
    let total: u64 = (0..(KEEP_PER_DIR + 40)).map(|i| 10 + i as u64).sum();
    assert_eq!(tree.bytes, total);
    assert_eq!(tree.files, (KEEP_PER_DIR + 40) as u64);
    assert_eq!(
        tree.children.len(),
        KEEP_PER_DIR + 1,
        "KEEP_PER_DIR largest plus one folded node"
    );
    let folded = tree
        .children
        .iter()
        .find(|c| c.name.contains("other files"))
        .unwrap();
    assert_eq!(folded.files, 40);
    let kept_min = tree
        .children
        .iter()
        .filter(|c| !c.name.contains("other files"))
        .map(|c| c.bytes)
        .min()
        .unwrap();
    assert!(kept_min > 10 + 39, "the smallest files are the folded ones");
    let sum: u64 = tree.children.iter().map(|c| c.bytes).sum();
    assert_eq!(sum, total, "folding loses no bytes");
}

#[test]
fn size_tree_stops_when_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for d in 0..30 {
        for f in 0..30 {
            write(&root.join(format!("d{d}/f{f}.bin")), 1);
        }
    }
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let tree = size_tree(root, &cancel, move |files, _| {
        if files >= 50 {
            c2.cancel();
        }
    });
    assert!(tree.files < 900, "walk stopped early: {}", tree.files);
}

fn collect(root: &Path, needle: &str, cancel: &CancelToken) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    search(root, needle, cancel, |batch| {
        hits.extend(batch);
        true
    });
    hits
}

#[test]
fn search_finds_names_case_insensitively_in_subfolders_only() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("Report.txt"), 1);
    write(&root.join("deep/er/REPORTS-2024.pdf"), 1);
    write(&root.join("deep/other.txt"), 1);
    fs::create_dir_all(root.join("deep/Reporting")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("deep"), root.join("loop")).unwrap();
    let hits = collect(root, "report", &CancelToken::new());
    let mut names: Vec<String> = hits.iter().map(|h| h.entry.name().to_string()).collect();
    names.sort();
    assert_eq!(names, vec!["REPORTS-2024.pdf", "Report.txt", "Reporting"]);
    let pdf = hits
        .iter()
        .find(|h| h.entry.name().ends_with(".pdf"))
        .unwrap();
    assert_eq!(pdf.parent, root.join("deep/er"));
    assert!(
        collect(root, "", &CancelToken::new()).is_empty(),
        "empty needle finds nothing"
    );
    assert!(collect(root, "   ", &CancelToken::new()).is_empty());
}

#[test]
fn search_is_breadth_first_and_capped() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("z/hit_deep.txt"), 1);
    write(&root.join("hit_top.txt"), 1);
    let hits = collect(root, "hit", &CancelToken::new());
    assert_eq!(
        hits[0].entry.name(),
        "hit_top.txt",
        "shallow results arrive first"
    );

    let big = tempfile::tempdir().unwrap();
    for i in 0..(SEARCH_CAP + 100) {
        write(&big.path().join(format!("d{}/m{i}.txt", i % 50)), 1);
    }
    let hits = collect(big.path(), "m", &CancelToken::new());
    assert_eq!(hits.len(), SEARCH_CAP);
}

#[test]
fn search_stops_when_sink_or_cancel_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..3000 {
        write(&root.join(format!("d{}/m{i}.txt", i % 30)), 1);
    }
    let mut got = 0;
    search(root, "m", &CancelToken::new(), |batch| {
        got += batch.len();
        false
    });
    assert!(got < 3000, "sink returning false stops the walk: {got}");
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(collect(root, "m", &cancel).is_empty());
}

/// Load: a 50 000-file tree is searched and sized in well under a few seconds,
/// and a one-character needle over it stays within the result cap.
#[test]
fn search_and_scan_stay_fast_and_bounded_on_fifty_thousand_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for d in 0..50 {
        let dir = root.join(format!("dir{d:02}"));
        fs::create_dir(&dir).unwrap();
        for f in 0..1000 {
            fs::write(dir.join(format!("file{f:04}.dat")), b"x").unwrap();
        }
    }
    let t = std::time::Instant::now();
    let hits = collect(root, "e", &CancelToken::new());
    let search_time = t.elapsed();
    assert_eq!(
        hits.len(),
        SEARCH_CAP,
        "capped, not 50 000 entries in memory"
    );
    assert!(search_time.as_secs() < 10, "search took {search_time:?}");

    let t = std::time::Instant::now();
    let tree = size_tree(root, &CancelToken::new(), |_, _| {});
    let scan_time = t.elapsed();
    assert_eq!(tree.files, 50_000);
    assert!(scan_time.as_secs() < 10, "scan took {scan_time:?}");
    let kept: usize = tree.children.iter().map(|d| d.children.len()).sum();
    assert_eq!(
        kept,
        50 * (KEEP_PER_DIR + 1),
        "each folder folds to 65 nodes"
    );
    eprintln!("search {search_time:?}, scan {scan_time:?}, kept nodes {kept}");

    // Many searches at once (one per open window) all finish and stay capped.
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let root = root.to_path_buf();
            std::thread::spawn(move || collect(&root, "file", &CancelToken::new()).len())
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap(), SEARCH_CAP);
    }
}

#[test]
fn size_tree_survives_a_very_deep_folder_chain() {
    let tmp = tempfile::tempdir().unwrap();
    let mut dir = tmp.path().to_path_buf();
    for i in 0..120 {
        dir.push(format!("d{i}"));
    }
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("leaf.bin"), vec![0u8; 321]).unwrap();
    let tree = size_tree(tmp.path(), &CancelToken::new(), |_, _| {});
    assert_eq!(
        tree.bytes, 321,
        "bytes below the recursion limit still count"
    );
    assert_eq!(tree.files, 1);
    let mut depth = 0;
    let mut node = &tree;
    while let Some(c) = node.children.first() {
        node = c;
        depth += 1;
    }
    assert!(depth <= 48, "tree kept to a bounded depth, got {depth}");
}
