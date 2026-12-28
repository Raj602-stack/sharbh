//! Integration tests for Wave 1B `GhostOdbManager` safety guards.

use srx_proto::{ChangeId, RepoHashAlgo};
use srx_vcs::{
    GhostOdbConfig, GhostOdbManager, HardenedGitRunner, MAX_GHOST_UNTRACKED_FILE_BYTES, RefBackend,
    VcsError, validate_ghost_worktree_root,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("srx-vcs-gg-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    assert!(fs::create_dir_all(&dir).is_ok());
    dir
}

fn init_repo(root: &Path) {
    let runner = HardenedGitRunner::new();
    assert!(runner.run(root, &["init", "-b", "main"], &[]).is_ok());
    assert!(
        runner
            .run(root, &["config", "user.name", "Sharbh Test"], &[])
            .is_ok()
    );
    assert!(
        runner
            .run(root, &["config", "user.email", "test@sharbh.local"], &[])
            .is_ok()
    );
    assert!(fs::write(root.join("tracked.txt"), "v1\n").is_ok());
    assert!(fs::write(root.join(".gitignore"), "ignored.log\n").is_ok());
    assert!(
        runner
            .run(root, &["add", "tracked.txt", ".gitignore"], &[])
            .is_ok()
    );
    assert!(
        runner
            .run(root, &["commit", "--no-gpg-sign", "-m", "init"], &[])
            .is_ok()
    );
}

#[test]
fn refuses_filesystem_root_and_home_dir() {
    let root_err = validate_ghost_worktree_root(Path::new("/"));
    assert!(matches!(
        root_err,
        Err(VcsError::UnsafeConfigBlocked { .. })
    ));

    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let home_path = PathBuf::from(home);
        let err = validate_ghost_worktree_root(&home_path);
        assert!(matches!(err, Err(VcsError::UnsafeConfigBlocked { .. })));
    }
}

#[test]
fn rollback_preserves_3mib_untracked_file_and_reports_restored_files() {
    let base = temp_dir("undo");
    let repo = base.join("repo");
    let state = base.join("state");
    assert!(fs::create_dir_all(&repo).is_ok());
    init_repo(&repo);

    // Create a 3 MiB untracked file (> 2 MiB cap) and an ignored file.
    let big_bytes = vec![b'Z'; (MAX_GHOST_UNTRACKED_FILE_BYTES as usize) + (1024 * 1024)];
    assert!(fs::write(repo.join("big.bin"), &big_bytes).is_ok());
    assert!(fs::write(repo.join("ignored.log"), "keep-ignored\n").is_ok());

    let runner = HardenedGitRunner::new();
    let mgr = GhostOdbManager::new(GhostOdbConfig::for_state_dir(&state, &repo), runner.clone());
    let change = ChangeId([0x11u8; 16]);
    let ghost = mgr
        .write_ghost_commit(
            &repo,
            RepoHashAlgo::Sha1,
            RefBackend::Files,
            &change,
            "cp-1",
        )
        .unwrap_or_else(|e| panic!("write_ghost_commit failed: {e}"));
    assert_eq!(ghost.excluded_files, vec!["big.bin".to_owned()]);

    // Mutate tracked file and add a small untracked file.
    assert!(fs::write(repo.join("tracked.txt"), "v2-mutated\n").is_ok());
    assert!(fs::write(repo.join("scratch.txt"), "delete-on-undo\n").is_ok());

    let expected = mgr
        .snapshot_worktree_tree_oid(&repo, RepoHashAlgo::Sha1, RefBackend::Files)
        .unwrap_or_else(|e| panic!("snapshot failed: {e}"));
    let report = mgr
        .rollback_to_ghost(
            &repo,
            RepoHashAlgo::Sha1,
            RefBackend::Files,
            &ghost,
            &expected,
        )
        .unwrap_or_else(|e| panic!("rollback failed: {e}"));

    assert_eq!(
        fs::read_to_string(repo.join("tracked.txt")).unwrap_or_default(),
        "v1\n"
    );
    assert!(
        !repo.join("scratch.txt").exists(),
        "small untracked file should be cleaned"
    );
    assert_eq!(
        fs::read(repo.join("big.bin")).unwrap_or_default().len(),
        big_bytes.len()
    );
    assert_eq!(
        fs::read_to_string(repo.join("ignored.log")).unwrap_or_default(),
        "keep-ignored\n"
    );
    assert!(report.excluded_files.contains(&"big.bin".to_owned()));
    assert!(report.restored_files.contains(&"tracked.txt".to_owned()));
    assert!(report.restored_files.contains(&"scratch.txt".to_owned()));

    let safety_ref = report.pre_rollback_ref.unwrap_or_default();
    assert!(!safety_ref.is_empty());
    let resolved = runner.run_utf8(
        &mgr.config().odb_root,
        &["rev-parse", "--verify", &safety_ref],
        &[],
    );
    assert!(
        resolved.is_ok(),
        "pre-rollback safety ref missing: {resolved:?}"
    );

    let _ = fs::remove_dir_all(&base);
}
