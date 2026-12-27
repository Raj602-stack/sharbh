#![forbid(unsafe_code)]
#![deny(rust_2018_idioms)]

//! Migration, CHECK constraints, active-turn uniqueness, atomic CAS race, and crash recovery tests
//! for `KERNEL_V14_USER_VERSION = 14` (`chat_turns`).

use rusqlite::{Connection, OpenFlags};
use srx_store::{
    ChatTurnApprovalOutcome, ChatTurnState, KERNEL_SCHEMA_VERSION, KERNEL_V1_DDL, KERNEL_V2_DDL,
    KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL, KERNEL_V3_DDL, KERNEL_V4_DDL, KERNEL_V5_DDL,
    KERNEL_V6_DDL, KERNEL_V7_DDL, KERNEL_V8_DDL, KERNEL_V9_DDL, KERNEL_V10_DDL, KERNEL_V11_DDL,
    KERNEL_V12_DDL, KERNEL_V13_DDL, KERNEL_V13_USER_VERSION, KERNEL_V14_TABLE_COUNT,
    KERNEL_V14_USER_VERSION, KernelStore, migration_backup_path_for,
};
use std::fs;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn seed_session(store: &KernelStore, session_id: [u8; 16], now_ns: i64) -> TestResult {
    let _ = store.create_chat_session(
        session_id,
        None,
        "/tmp/repo",
        "test",
        "Build",
        "Supervised",
        "Tier0",
        "AirgapLocal",
        now_ns,
    )?;
    Ok(())
}

#[test]
fn fresh_db_has_v14_schema_and_79_tables() -> TestResult {
    let dir = std::env::temp_dir().join(format!("srx-store-v14-fresh-{}", Uuid::now_v7()));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("srx-kernel.db");
    let store = KernelStore::open(&db_path)?;
    assert_eq!(KERNEL_SCHEMA_VERSION, KERNEL_V14_USER_VERSION);
    assert_eq!(KERNEL_V14_TABLE_COUNT, 79);
    assert_eq!(store.user_version()?, KERNEL_V14_USER_VERSION);
    assert_eq!(store.table_count()?, KERNEL_V14_TABLE_COUNT);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn v13_to_v14_migration_creates_backup_and_preserves_sessions() -> TestResult {
    let dir = std::env::temp_dir().join(format!("srx-store-v14-mig-{}", Uuid::now_v7()));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("srx-kernel.db");
    let sid = [0x11u8; 16];

    {
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(&format!(
            "{KERNEL_V1_DDL}\n{KERNEL_V2_DDL}\n{KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL}\n{KERNEL_V3_DDL}\n{KERNEL_V4_DDL}\n{KERNEL_V5_DDL}\n{KERNEL_V6_DDL}\n{KERNEL_V7_DDL}\n{KERNEL_V8_DDL}\n{KERNEL_V9_DDL}\n{KERNEL_V10_DDL}\n{KERNEL_V11_DDL}\n{KERNEL_V12_DDL}\n{KERNEL_V13_DDL}\nPRAGMA user_version = {KERNEL_V13_USER_VERSION};"
        ))?;
        conn.execute(
            "INSERT INTO sessions (session_id, repo_id, title, autonomy_mode, agent_mode, sandbox_tier, egress_tier, tainted, created_ns, updated_ns)
             VALUES (?1, '/tmp/repo', 'kept', 'Supervised', 'Build', 'Tier0', 'AirgapLocal', 0, 100, 100)",
            rusqlite::params![sid.as_slice()],
        )?;
    }

    let store = KernelStore::open_at(&db_path, 2_000)?;
    assert_eq!(store.user_version()?, KERNEL_V14_USER_VERSION);
    assert_eq!(store.table_count()?, KERNEL_V14_TABLE_COUNT);
    let bak = migration_backup_path_for(&db_path, KERNEL_V14_USER_VERSION);
    assert!(bak.is_file(), "missing v14 backup: {}", bak.display());
    let bak_conn = Connection::open_with_flags(&bak, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let bak_ver: u32 = bak_conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    assert_eq!(bak_ver, KERNEL_V13_USER_VERSION);
    drop(bak_conn);

    assert!(store.get_chat_session(sid)?.is_some());
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn chat_turns_enforces_oid_padding_and_one_active_turn_per_session() -> TestResult {
    let dir = std::env::temp_dir().join(format!("srx-store-v14-checks-{}", Uuid::now_v7()));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("srx-kernel.db");
    let store = KernelStore::open(&db_path)?;
    let sid = [0x21u8; 16];
    let t1 = [0x31u8; 16];
    let t2 = [0x32u8; 16];
    seed_session(&store, sid, 100)?;

    let row = store.create_chat_turn(t1, sid, 0, "local", "qwen", 100)?;
    assert_eq!(row.state, ChatTurnState::Queued);

    // Second active turn on same session must fail partial UNIQUE index.
    assert!(
        store
            .create_chat_turn(t2, sid, 1, "local", "qwen", 101)
            .is_err()
    );

    // SHA-1 (oid_algo=1) rejects non-zero trailing 12 bytes.
    let mut bad_sha1 = [0u8; 32];
    bad_sha1[25] = 0xAA;
    assert!(
        store
            .record_chat_turn_checkpoint(t1, None, None, 1, Some(bad_sha1), None, "[]", 102)
            .is_err()
    );

    // SHA-1 accepts zero-padded 20-byte OID; SHA-256 accepts full 32 bytes.
    let mut good_sha1 = [0u8; 32];
    good_sha1[..20].fill(0x55);
    assert!(store.record_chat_turn_checkpoint(
        t1,
        Some([0x41u8; 16]),
        None,
        1,
        Some(good_sha1),
        None,
        r#"["big.bin"]"#,
        103,
    )?);

    let full_sha256 = [0x77u8; 32];
    assert!(store.record_chat_turn_checkpoint(
        t1,
        None,
        Some([0x42u8; 16]),
        2,
        Some(full_sha256),
        Some(full_sha256),
        "[]",
        104,
    )?);

    assert!(store.complete_chat_turn(t1, None, 105)?);
    // After completion, a new turn is permitted on the same session.
    let next = store.create_chat_turn(t2, sid, 1, "local", "qwen", 106)?;
    assert_eq!(next.state, ChatTurnState::Queued);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn chat_turn_approval_cas_race_digest_ttl_and_startup_recovery() -> TestResult {
    let dir = std::env::temp_dir().join(format!("srx-store-v14-cas-{}", Uuid::now_v7()));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("srx-kernel.db");
    let store = KernelStore::open(&db_path)?;

    let s1 = [0x51u8; 16];
    let s2 = [0x52u8; 16];
    let s3 = [0x53u8; 16];
    let s4 = [0x54u8; 16];
    for s in [s1, s2, s3, s4] {
        seed_session(&store, s, 1_000)?;
    }

    // 1. Cancel wins vs approval resolve.
    let t_cancel = [0x61u8; 16];
    let ap_cancel = [0x71u8; 16];
    let digest = [0xAAu8; 32];
    store.create_chat_turn(t_cancel, s1, 0, "local", "m", 1_000)?;
    assert!(store.mark_chat_turn_running(t_cancel, 1, 1_001)?);
    assert!(
        store
            .set_chat_turn_awaiting_approval(t_cancel, ap_cancel, digest, "[]", 0, 10_000, 1_002,)?
    );
    assert!(matches!(
        store.cancel_chat_turn(t_cancel, 1_003)?,
        ChatTurnApprovalOutcome::Applied(r) if r.state == ChatTurnState::Cancelled
    ));
    assert_eq!(
        store.resolve_chat_turn_approval(ap_cancel, true, Some(digest), 1_004)?,
        ChatTurnApprovalOutcome::NotFound
    );

    // 2. Digest mismatch and TTL expiry reject without mutating state.
    let t_ap = [0x62u8; 16];
    let ap_valid = [0x72u8; 16];
    store.create_chat_turn(t_ap, s2, 0, "local", "m", 1_000)?;
    assert!(store.mark_chat_turn_running(t_ap, 1, 1_001)?);
    assert!(store.set_chat_turn_awaiting_approval(t_ap, ap_valid, digest, "[]", 0, 5_000, 1_002,)?);
    assert_eq!(
        store.resolve_chat_turn_approval(ap_valid, true, Some([0xBBu8; 32]), 2_000)?,
        ChatTurnApprovalOutcome::PayloadDigestMismatch
    );
    assert_eq!(
        store.resolve_chat_turn_approval(ap_valid, true, Some(digest), 6_000)?,
        ChatTurnApprovalOutcome::Expired
    );
    assert!(matches!(
        store.resolve_chat_turn_approval(ap_valid, true, Some(digest), 3_000)?,
        ChatTurnApprovalOutcome::Applied(r) if r.state == ChatTurnState::ToolExecuting
    ));
    // Subsequent cancel wins cleanly over active ToolExecuting; repeated cancel conflicts.
    assert!(matches!(
        store.cancel_chat_turn(t_ap, 3_001)?,
        ChatTurnApprovalOutcome::Applied(r) if r.state == ChatTurnState::Cancelled
    ));
    assert!(matches!(
        store.cancel_chat_turn(t_ap, 3_002)?,
        ChatTurnApprovalOutcome::StateConflict {
            current_state: ChatTurnState::Cancelled
        }
    ));

    // 3. Startup recovery marks Running/ToolExecuting WorkerCrashed, expires stale approval, keeps valid approval.
    let t_run = [0x63u8; 16];
    let t_exp = [0x64u8; 16];
    let t_keep = [0x65u8; 16];
    store.create_chat_turn(t_run, s2, 1, "local", "m", 4_000)?;
    assert!(store.mark_chat_turn_running(t_run, 2, 4_001)?);

    store.create_chat_turn(t_exp, s3, 0, "local", "m", 4_000)?;
    assert!(store.mark_chat_turn_running(t_exp, 2, 4_001)?);
    assert!(store.set_chat_turn_awaiting_approval(
        t_exp,
        [0x73u8; 16],
        digest,
        "[]",
        0,
        4_500,
        4_002,
    )?);

    store.create_chat_turn(t_keep, s4, 0, "local", "m", 4_000)?;
    assert!(store.mark_chat_turn_running(t_keep, 2, 4_001)?);
    assert!(store.set_chat_turn_awaiting_approval(
        t_keep,
        [0x74u8; 16],
        digest,
        "[]",
        0,
        9_000,
        4_002,
    )?);

    let report = store.reconcile_chat_turns_on_startup(5_000)?;
    assert_eq!(report.crashed_turns, vec![t_run]);
    assert_eq!(report.expired_approvals, vec![t_exp]);
    assert_eq!(report.retained_pending_approvals, 1);

    let r_run = store.get_chat_turn(t_run)?.ok_or("missing crashed row")?;
    assert_eq!(r_run.state, ChatTurnState::Failed);
    assert_eq!(r_run.error_code.as_deref(), Some("worker_crashed"));

    let r_exp = store.get_chat_turn(t_exp)?.ok_or("missing expired row")?;
    assert_eq!(r_exp.state, ChatTurnState::Failed);
    assert_eq!(r_exp.error_code.as_deref(), Some("approval_expired"));

    let pending = store.list_pending_chat_approvals()?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].turn_id, t_keep);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
