#![forbid(unsafe_code)]
#![deny(rust_2018_idioms)]

//! Migration, pre-DDL backup hold, path validation, uniqueness, and crash-recovery reaper tests
//! for `KERNEL_V14_USER_VERSION = 13` (`worktree_leases`).

use rusqlite::{Connection, OpenFlags};
use srx_store::{
    KERNEL_SCHEMA_VERSION, KERNEL_V1_DDL, KERNEL_V2_DDL, KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL,
    KERNEL_V3_DDL, KERNEL_V4_DDL, KERNEL_V5_DDL, KERNEL_V6_DDL, KERNEL_V7_DDL, KERNEL_V8_DDL,
    KERNEL_V9_DDL, KERNEL_V10_DDL, KERNEL_V11_DDL, KERNEL_V12_DDL, KERNEL_V12_USER_VERSION,
    KERNEL_V14_TABLE_COUNT, KERNEL_V14_USER_VERSION, KernelStore, MIGRATION_BACKUP_HOLD_NS,
    PtcCheckpointRow, migration_backup_path_for,
};
use std::fs;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TWENTY_FOUR_HOURS_NS: i64 = 24 * 60 * 60 * 1_000_000_000;

#[test]
fn v12_to_v13_migration_preserves_ptc_and_roam_and_holds_backup_24h() -> TestResult {
    assert_eq!(MIGRATION_BACKUP_HOLD_NS, TWENTY_FOUR_HOURS_NS);
    assert_eq!(KERNEL_SCHEMA_VERSION, KERNEL_V14_USER_VERSION);

    let dir = std::env::temp_dir().join(format!("srx-store-v13-mig-{}", Uuid::now_v7()));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("srx-kernel.db");

    {
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(&format!(
            "{KERNEL_V1_DDL}\n{KERNEL_V2_DDL}\n{KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL}\n{KERNEL_V3_DDL}\n{KERNEL_V4_DDL}\n{KERNEL_V5_DDL}\n{KERNEL_V6_DDL}\n{KERNEL_V7_DDL}\n{KERNEL_V8_DDL}\n{KERNEL_V9_DDL}\n{KERNEL_V10_DDL}\n{KERNEL_V11_DDL}\n{KERNEL_V12_DDL}\nPRAGMA user_version = {KERNEL_V12_USER_VERSION};"
        ))?;
        let row = PtcCheckpointRow {
            checkpoint_id: [0x31; 16],
            session_id: [0x32; 16],
            exec_id: 42,
            resume_seq: 1,
            cas_digest: [0x33; 32],
            aead_nonce: [0x34; 12],
            approval_nonce: [0x35; 32],
            head_oid: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            touched_digests_json: "{}".to_owned(),
            created_ns: 1_000,
            expires_ns: 99_000,
            consumed_ns: None,
        };
        conn.execute(
            "INSERT INTO ptc_checkpoints (
                checkpoint_id, session_id, exec_id, resume_seq, cas_digest, aead_nonce,
                approval_nonce, head_oid, touched_digests_json, created_ns, expires_ns, consumed_ns
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL)",
            rusqlite::params![
                row.checkpoint_id.as_slice(),
                row.session_id.as_slice(),
                row.exec_id as i64,
                i64::from(row.resume_seq),
                row.cas_digest.as_slice(),
                row.aead_nonce.as_slice(),
                row.approval_nonce.as_slice(),
                row.head_oid,
                row.touched_digests_json,
                row.created_ns,
                row.expires_ns,
            ],
        )?;
        conn.execute(
            "INSERT INTO roam_places (
                place_id, parent_id, kind_u8, title, private_flag, inherit_things, pinned, archived, created_ns, updated_ns
             ) VALUES ('global', NULL, 0, 'Global', 0, 1, 1, 0, 100, 100)",
            [],
        )?;
    }

    let t0 = 5_000_000_000i64;
    let store = KernelStore::open_at(&db_path, t0)?;
    assert_eq!(store.user_version()?, KERNEL_V14_USER_VERSION);
    assert_eq!(store.table_count()?, KERNEL_V14_TABLE_COUNT);
    assert!(store.get_ptc_checkpoint([0x31; 16])?.is_some());
    assert_eq!(store.list_roam_places(false, 20)?.len(), 1);

    let bak = migration_backup_path_for(&db_path, KERNEL_V14_USER_VERSION);
    assert!(bak.is_file(), "missing v13 backup: {}", bak.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(&bak)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "backup must have 0o600 mode, got {mode:#o}");
    }
    let bak_conn = Connection::open_with_flags(&bak, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let bak_ver: u32 = bak_conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    assert_eq!(bak_ver, KERNEL_V12_USER_VERSION);
    drop(bak_conn);

    assert!(!store.finalize_migration_backup(t0 + TWENTY_FOUR_HOURS_NS - 1)?);
    assert!(bak.exists());
    assert!(store.finalize_migration_backup(t0 + TWENTY_FOUR_HOURS_NS)?);
    assert!(!bak.exists());

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn worktree_lease_validation_uniqueness_and_orphan_reaper() -> TestResult {
    let store = KernelStore::open_in_memory()?;
    let wt_live = "/worktrees/sharbh-live";
    let wt_dead = "/worktrees/sharbh-dead";
    let wt_reused = "/worktrees/sharbh-reused";

    // Reject invalid lease inputs.
    assert!(
        store
            .acquire_worktree_lease([0u8; 16], 100, 10, wt_live, 1)
            .is_err()
    );
    assert!(
        store
            .acquire_worktree_lease([0x01; 16], 0, 10, wt_live, 1)
            .is_err()
    );
    assert!(
        store
            .acquire_worktree_lease([0x01; 16], 100, 10, "relative/path", 1)
            .is_err()
    );
    assert!(
        store
            .acquire_worktree_lease([0x01; 16], 100, 10, "/wt/../escape", 1)
            .is_err()
    );
    assert!(
        store
            .acquire_worktree_lease([0x01; 16], 100, 10, "/wt/bad\u{202E}name", 1)
            .is_err()
    );
    assert!(
        store
            .acquire_worktree_lease([0x01; 16], 100, 10, wt_live, -1)
            .is_err()
    );

    // Acquire three leases and verify active-path uniqueness.
    store.acquire_worktree_lease([0x01; 16], 1001, 50_000, wt_live, 100)?;
    assert!(
        store
            .acquire_worktree_lease([0x02; 16], 1002, 50_001, wt_live, 101)
            .is_err()
    );
    store.acquire_worktree_lease([0x03; 16], 1003, 60_000, wt_dead, 102)?;
    store.acquire_worktree_lease([0x04; 16], 1004, 70_000, wt_reused, 103)?;
    assert_eq!(store.list_active_worktree_leases()?.len(), 3);

    // Reap dead PID (1003 -> None) and PID-reused owner (1004 -> different start time).
    let report = store.reap_dead_worktree_leases(200, |pid| match pid {
        1001 => Some(50_000),
        1003 => None,
        1004 => Some(99_999),
        _ => None,
    })?;
    assert_eq!(report.inspected, 3);
    assert_eq!(report.reaped_lease_ids, vec![[0x03; 16], [0x04; 16]]);
    assert_eq!(
        report.reaped_paths,
        vec![wt_dead.to_owned(), wt_reused.to_owned()]
    );

    let remaining = store.list_active_worktree_leases()?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].lease_id, [0x01; 16]);

    // After reaping, a new lease can reuse the freed path.
    store.acquire_worktree_lease([0x05; 16], 2003, 80_000, wt_dead, 250)?;
    assert!(store.release_worktree_lease([0x05; 16], 300)?);
    assert!(!store.release_worktree_lease([0x05; 16], 301)?);
    assert_eq!(store.list_active_worktree_leases()?.len(), 1);
    Ok(())
}
