//! Integration tests for `srx-kernel.db` `v11 -> v12` migration (`CapFlags::ROAM_PARITY_V1`).

use rusqlite::Connection;
use srx_proto::{
    RoamCanvasOpDto, RoamCanvasTool, RoamInboxItemDto, RoamInheritMode, RoamInviteDto,
    RoamOnboardingDto, RoamPlaceDto, RoamPlaceKind, RoamRequestKind, RoamRole, RoamThingDto,
    RoamThingKind,
};
use srx_store::{
    KERNEL_SCHEMA_VERSION, KERNEL_V1_DDL, KERNEL_V2_DDL, KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL,
    KERNEL_V3_DDL, KERNEL_V4_DDL, KERNEL_V5_DDL, KERNEL_V6_DDL, KERNEL_V7_DDL, KERNEL_V8_DDL,
    KERNEL_V9_DDL, KERNEL_V10_DDL, KERNEL_V11_DDL, KERNEL_V11_USER_VERSION, KERNEL_V14_TABLE_COUNT,
    KERNEL_V14_USER_VERSION, KernelStore, migration_backup_path_for,
};

#[test]
fn migrates_v11_to_v12_and_roundtrips_roam_tables() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = std::env::temp_dir().join(format!("srx-roam-v12-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp)?;
    let db_path = tmp.join("srx-kernel.db");
    {
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(&format!(
            "{KERNEL_V1_DDL}\n{KERNEL_V2_DDL}\n{KERNEL_V2_SINGLE_HEAVY_GPU_INDEX_DDL}\n{KERNEL_V3_DDL}\n{KERNEL_V4_DDL}\n{KERNEL_V5_DDL}\n{KERNEL_V6_DDL}\n{KERNEL_V7_DDL}\n{KERNEL_V8_DDL}\n{KERNEL_V9_DDL}\n{KERNEL_V10_DDL}\n{KERNEL_V11_DDL}\nPRAGMA user_version = {KERNEL_V11_USER_VERSION};"
        ))?;
    }

    let store = KernelStore::open_at(&db_path, 1_000)?;
    assert_eq!(KERNEL_SCHEMA_VERSION, KERNEL_V14_USER_VERSION);
    assert_eq!(store.user_version()?, KERNEL_V14_USER_VERSION);
    assert_eq!(store.table_count()?, KERNEL_V14_TABLE_COUNT);
    assert!(migration_backup_path_for(&db_path, KERNEL_V14_USER_VERSION).exists());

    store.upsert_roam_place(
        &RoamPlaceDto {
            place_id: "global".to_owned(),
            parent_id: None,
            kind: RoamPlaceKind::Global,
            title: "Global".to_owned(),
            private_flag: false,
            inherit_things: true,
            pinned: true,
            archived: false,
            updated_ns: 100,
        },
        100,
    )?;
    assert_eq!(store.list_roam_places(false, 20)?.len(), 1);

    store.upsert_roam_thing(
        &RoamThingDto {
            thing_id: "t-doc".to_owned(),
            place_id: "global".to_owned(),
            kind: RoamThingKind::Document,
            inherit_mode: RoamInheritMode::Inherit,
            title: "Spec".to_owned(),
            payload_json: "{}".to_owned(),
            updated_ns: 100,
        },
        100,
    )?;
    store.upsert_roam_thing(
        &RoamThingDto {
            thing_id: "t-cfg".to_owned(),
            place_id: "global".to_owned(),
            kind: RoamThingKind::McpServer,
            inherit_mode: RoamInheritMode::OverrideHere,
            title: "MCP".to_owned(),
            payload_json: "{}".to_owned(),
            updated_ns: 100,
        },
        100,
    )?;
    assert_eq!(store.list_roam_things(false, 20)?.len(), 1);
    assert_eq!(store.list_roam_things(true, 20)?.len(), 2);

    store.set_roam_place_role("global", "mira", "person", RoamRole::Admin, 100)?;
    assert_eq!(
        store.get_roam_place_role("global", "mira")?,
        RoamRole::Admin
    );

    store.create_roam_invite(
        &RoamInviteDto {
            invite_id: "inv-1".to_owned(),
            slug: "slug-1".to_owned(),
            scope_place_id: "global".to_owned(),
            scope_thing_id: None,
            role: RoamRole::Participant,
            max_uses: 5,
            used_count: 0,
            expires_ns: 9_999,
            revoked_ns: None,
        },
        100,
    )?;
    assert!(store.revoke_roam_invite("inv-1", 200)?);
    assert!(store.list_roam_invites(10)?[0].revoked_ns.is_some());

    store.set_roam_read_mark("sess-1", "mira", 500, 500)?;
    store.insert_roam_inbox_request(
        &RoamInboxItemDto {
            request_id: "req-1".to_owned(),
            session_id: "sess-1".to_owned(),
            place_id: "global".to_owned(),
            kind: RoamRequestKind::Question,
            title: "Pick branch".to_owned(),
            detail_json: "{}".to_owned(),
            status: "pending".to_owned(),
            created_ns: 100,
            resolved_ns: None,
        },
        100,
    )?;
    assert_eq!(store.list_roam_inbox_requests(10)?.len(), 1);
    assert_eq!(
        store
            .resolve_roam_inbox_request("req-1", "submitted", 200)?
            .map(|r| r.status),
        Some("submitted".to_owned())
    );

    store.append_roam_canvas_op(&RoamCanvasOpDto {
        op_id: "op-1".to_owned(),
        place_id: "global".to_owned(),
        author_id: "mira".to_owned(),
        tool: RoamCanvasTool::Box,
        payload_json: "{\"x\":10}".to_owned(),
        undone: false,
        created_ns: 100,
    })?;
    assert_eq!(store.list_roam_canvas_ops("global", 10)?.len(), 1);
    assert!(store.undo_last_roam_canvas_op("global", "mira")?);
    assert!(store.list_roam_canvas_ops("global", 10)?.is_empty());

    store.index_roam_message("m-1", "sess-1", "global", "mira", "ship roam parity", 100)?;
    assert_eq!(store.search_roam_messages("roam", None, 10)?.len(), 1);

    store.upsert_roam_onboarding(
        &RoamOnboardingDto {
            profile_id: "default".to_owned(),
            completed_mask: 0b111,
            current_step: 3,
            dismissed: false,
            reset: false,
            updated_ns: 100,
        },
        100,
    )?;
    assert_eq!(store.get_roam_onboarding("default")?.completed_mask, 0b111);

    // Subtree archive/restore, move cycle check + MovePreview, and plugin override persistence.
    store.upsert_roam_place(
        &RoamPlaceDto {
            place_id: "proj-a".to_owned(),
            parent_id: Some("global".to_owned()),
            kind: RoamPlaceKind::Project,
            title: "Project A".to_owned(),
            private_flag: false,
            inherit_things: true,
            pinned: false,
            archived: false,
            updated_ns: 100,
        },
        100,
    )?;
    store.upsert_roam_place(
        &RoamPlaceDto {
            place_id: "proj-b".to_owned(),
            parent_id: Some("global".to_owned()),
            kind: RoamPlaceKind::Project,
            title: "Project B".to_owned(),
            private_flag: false,
            inherit_things: true,
            pinned: false,
            archived: false,
            updated_ns: 100,
        },
        100,
    )?;
    store.upsert_roam_place(
        &RoamPlaceDto {
            place_id: "child-a".to_owned(),
            parent_id: Some("proj-a".to_owned()),
            kind: RoamPlaceKind::Session,
            title: "Child A".to_owned(),
            private_flag: false,
            inherit_things: true,
            pinned: false,
            archived: false,
            updated_ns: 100,
        },
        100,
    )?;
    assert!(
        store
            .move_roam_place("proj-a", "child-a", false, 110)
            .is_err()
    );
    let preview = store.move_roam_place("child-a", "proj-b", true, 110)?;
    assert!(!preview.moved);
    assert_eq!(preview.subtree_size, 1);
    let moved = store.move_roam_place("child-a", "proj-b", false, 110)?;
    assert!(moved.moved);
    assert_eq!(store.archive_roam_place_subtree("proj-b", false, 120)?, 2);
    assert_eq!(store.archive_roam_place_subtree("proj-b", true, 130)?, 2);
    assert!(
        store
            .archive_roam_place_subtree("global", false, 130)
            .is_err()
    );

    store.set_roam_plugin_override("srx.canvas", false, 140)?;
    assert_eq!(
        store.get_roam_plugin_overrides()?.get("srx.canvas"),
        Some(&false)
    );
    assert!(
        !store
            .list_roam_things(true, 100)?
            .iter()
            .any(|t| t.thing_id.starts_with("plugin:")),
        "internal plugin override rows must not leak into list_roam_things"
    );

    drop(store);
    {
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "user_version", KERNEL_SCHEMA_VERSION + 1)?;
    }
    assert!(KernelStore::open_at(&db_path, 2_000).is_err());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}
