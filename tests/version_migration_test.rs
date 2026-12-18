//! Integration tests for `.regen2000proj` schema migration and backup creation.

#![allow(clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests {
    use regenerator2000_core::state::{
        Addr, AddressRegion, AppState, BlockType, ExternalSpace, GlobalConfigUpdate, Label,
        LabelKind, LabelType, Location, OffsetRadix, PROJECT_FORMAT_VERSION, ProjectSaveContext,
        RegionId, RegionKind, SymbolicOffset, SymbolicOffsetBase, TargetSpace,
        encode_raw_data_to_base64,
    };
    #[cfg(unix)]
    use regenerator2000_core::{CoreError, ProjectError};
    use serde_json::{Value, json};
    use std::env;
    use std::fs;
    #[cfg(unix)]
    use std::fs::{OpenOptions, Permissions};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::process;

    fn make_test_json(include_version: Option<u32>) -> String {
        let raw_data_b64 = encode_raw_data_to_base64(&[0xEA]).expect("encode single NOP byte");
        let version_part = match include_version {
            Some(v) => format!("\"version\": {v},"),
            None => String::new(),
        };
        format!(
            "{{{version_part} \"origin\": 4096, \"raw_data_base64\": \"{raw_data_b64}\", \"blocks\": [{{\"start\":0,\"end\":0,\"type_\":\"Code\"}}]}}"
        )
    }

    #[test]
    fn test_load_project_without_version_field() {
        // Craft a minimal project JSON *without* a "version" key.
        // The serde default should treat it as version 1 and load successfully.
        let json = make_test_json(None);

        let mut path = env::temp_dir();
        path.push("test_no_version.regen2000proj");
        fs::write(&path, json).expect("write versionless test project");

        let mut app_state = AppState::new();
        let loaded = app_state
            .load_project(&path)
            .expect("Should load project without version field");
        assert_eq!(
            loaded.migrated_from_version,
            Some(1),
            "Versionless project should report migration from v1"
        );

        // Cleanup
        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_load_project_with_future_version_does_not_mutate_prior_state() {
        // A project file with a version far in the future should be rejected BEFORE deserializing
        // or mutating existing loaded state.
        let json = make_test_json(Some(999));

        let mut path = env::temp_dir();
        path.push(format!(
            "test_future_version_{}.regen2000proj",
            process::id()
        ));
        fs::write(&path, json).expect("write future-version test project");

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xA9, 0x00, 0x60];
        app_state.block_types = vec![BlockType::Code; 3];
        let region = AddressRegion {
            id: RegionId(1),
            file_start: 1,
            file_end: 3,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("stub".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        app_state
            .create_add_region_command(region)
            .expect("create initial region command")
            .apply(&mut app_state);

        let result = app_state.load_project(path.clone());
        assert!(result.is_err(), "Should reject future version project");
        let err_msg = match result {
            Err(e) => e.to_string(),
            Ok(_) => panic!("Expected error for future version"),
        };
        assert!(
            err_msg.contains("newer"),
            "Error should mention newer version: {err_msg}"
        );
        // Prior state remains untouched after failed v999 load
        assert_eq!(app_state.origin(), Addr(0x0801));
        assert_eq!(app_state.raw_data, vec![0xA9, 0x00, 0x60]);
        assert_eq!(app_state.address_map.regions().len(), 1);

        // Cleanup
        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_golden_v1_fixtures_migrate_and_resave_as_v2() {
        for fixture in [
            "tests/6502/rq_intro_01.regen2000proj",
            "tests/6502/test_text.regen2000proj",
            "tests/6502/test_dispatch_table.regen2000proj",
        ] {
            let mut app_state = AppState::new();
            let loaded = app_state
                .load_project(fixture)
                .unwrap_or_else(|e| panic!("failed to load v1 fixture {fixture}: {e}"));
            assert_eq!(
                loaded.migrated_from_version,
                Some(1),
                "v1 fixture {fixture} must report migrated_from_version == Some(1)"
            );
            assert!(
                !app_state.raw_data.is_empty(),
                "fixture {fixture} should have raw_data"
            );
            assert!(
                app_state.address_map.regions().is_empty(),
                "migrated v1 fixture {fixture} should start with empty regions"
            );

            let mut out_path = env::temp_dir();
            let slug = fixture.replace('/', "_");
            out_path.push(format!("test_migrated_v2_{}_{slug}", process::id()));
            app_state.project_path = Some(out_path.clone());
            app_state
                .save_project(
                    ProjectSaveContext {
                        cursor_address: loaded.cursor_address,
                        cursor_offset: loaded.cursor_offset,
                        hexdump_view_mode: loaded.hexdump_view_mode,
                        splitters: app_state.splitters.clone(),
                        ..Default::default()
                    },
                    GlobalConfigUpdate::Skip,
                )
                .unwrap_or_else(|e| panic!("failed to save migrated {fixture}: {e}"));

            let saved_json =
                fs::read_to_string(&out_path).expect("read migrated v2 project output");
            let parsed: Value =
                serde_json::from_str(&saved_json).expect("parse migrated v2 project JSON");
            assert_eq!(
                parsed["version"],
                json!(PROJECT_FORMAT_VERSION),
                "re-saved {fixture} must write version 2"
            );
            assert!(
                parsed.get("annotations").is_some(),
                "re-saved {fixture} must use non-flattened annotations object"
            );

            let mut reloaded = AppState::new();
            let reloaded_data = reloaded
                .load_project(&out_path)
                .unwrap_or_else(|e| panic!("failed to reload v2 {fixture}: {e}"));
            assert_eq!(
                reloaded_data.migrated_from_version, None,
                "v2 project {fixture} must not report migrated_from_version"
            );
            assert_eq!(
                reloaded.raw_data, app_state.raw_data,
                "{fixture}: raw_data mismatch after v2 reload"
            );
            assert_eq!(
                reloaded.origin(),
                app_state.origin(),
                "{fixture}: origin mismatch after v2 reload"
            );
            assert_eq!(
                reloaded.labels, app_state.labels,
                "{fixture}: labels mismatch after v2 reload"
            );
            assert_eq!(
                reloaded.annotations, app_state.annotations,
                "{fixture}: annotations mismatch after v2 reload"
            );
            assert_eq!(
                reloaded.splitters, app_state.splitters,
                "{fixture}: splitters mismatch after v2 reload"
            );

            let _ = fs::remove_file(out_path);
        }
    }

    #[test]
    fn test_v2_multi_region_save_load_stability() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xEA; 32];
        app_state.block_types = vec![BlockType::Code; 32];

        // R1: [4, 12) @ $0334 with pre_label
        // R2: [12, 20) @ $0334 (overlapping runtime origin)
        // R3: [20, 26) @ $0500 (isolated 1541)
        // R4: [26, 32) NonAddressable
        let r1 = AddressRegion {
            id: RegionId(1),
            file_start: 4,
            file_end: 12,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("Overlay1".to_string()),
            pre_label: Some("stub_src".to_string()),
            disallow_inward: false,
            disallow_outward: false,
        };
        let r2 = AddressRegion {
            id: RegionId(2),
            file_start: 12,
            file_end: 20,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0334),
            },
            name: Some("Overlay2".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        let r3 = AddressRegion {
            id: RegionId(3),
            file_start: 20,
            file_end: 26,
            kind: RegionKind::Relocated {
                runtime_origin: Addr(0x0500),
            },
            name: Some("Drive1541".to_string()),
            pre_label: None,
            disallow_inward: true,
            disallow_outward: true,
        };
        let r4 = AddressRegion {
            id: RegionId(4),
            file_start: 26,
            file_end: 32,
            kind: RegionKind::NonAddressable,
            name: Some("Padding".to_string()),
            pre_label: None,
            disallow_inward: false,
            disallow_outward: false,
        };
        for r in [r1, r2, r3, r4] {
            app_state
                .create_add_region_command(r)
                .expect("create multi-region setup command")
                .apply(&mut app_state);
        }

        // TargetSpace::Region(R1) pin + SymbolicOffsetBase::PreLabel(R1) + Isolated(R3) label/annotation
        app_state.annotations.update(Location::Offset(0), |e| {
            e.target_region = Some(TargetSpace::Region(RegionId(1)));
            e.operand_offset = Some(SymbolicOffset {
                base: SymbolicOffsetBase::PreLabel(RegionId(1)),
                offset: -1,
                radix: OffsetRadix::Decimal,
            });
        });
        let isolated_loc = Location::External {
            addr: Addr(0x1800),
            space: ExternalSpace::Isolated(RegionId(3)),
        };
        app_state.labels.insert(
            isolated_loc,
            vec![Label {
                name: "via1_pb".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ExternalJump,
            }],
        );
        app_state.annotations.update(isolated_loc, |e| {
            e.user_side_comment = Some("1541 VIA1 Port B".to_string());
        });

        let mut path = env::temp_dir();
        path.push(format!(
            "test_v2_multi_region_roundtrip_{}.regen2000proj",
            process::id()
        ));
        app_state.project_path = Some(path.clone());

        // Cursor placed inside R2 (offset 14 -> runtime $0336)
        let ctx = ProjectSaveContext {
            cursor_address: Some(Addr(0x0336)),
            cursor_offset: Some(14),
            ..Default::default()
        };
        app_state
            .save_project(ctx, GlobalConfigUpdate::Skip)
            .expect("save v2 multi-region project");
        let json1 = fs::read_to_string(&path).expect("read initial saved v2 JSON");

        let mut reloaded = AppState::new();
        let loaded = reloaded
            .load_project(&path)
            .expect("reload v2 multi-region project");

        assert_eq!(loaded.cursor_offset, Some(14));
        assert_eq!(loaded.cursor_address, Some(Addr(0x0336)));
        assert_eq!(reloaded.address_map, app_state.address_map);
        assert_eq!(reloaded.annotations, app_state.annotations);
        assert_eq!(
            reloaded.labels.get(&isolated_loc),
            app_state.labels.get(&isolated_loc)
        );

        reloaded.project_path = Some(path.clone());
        reloaded
            .save_project(
                ProjectSaveContext {
                    cursor_address: loaded.cursor_address,
                    cursor_offset: loaded.cursor_offset,
                    ..Default::default()
                },
                GlobalConfigUpdate::Skip,
            )
            .expect("re-save v2 multi-region project");
        let json2 = fs::read_to_string(&path).expect("read re-saved v2 JSON");
        assert_eq!(json1, json2, "v2 save->load->save must be byte-identical");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn test_save_project_includes_version() {
        let mut app_state = AppState::new();
        let mut temp_path = env::temp_dir();
        temp_path.push("test_save_version.regen2000proj");
        app_state.project_path = Some(temp_path.clone());

        // Minimal data so save doesn't fail
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA]; // 1 NOP
        app_state.block_types = vec![BlockType::Code];

        app_state
            .save_project(ProjectSaveContext::default(), GlobalConfigUpdate::Skip)
            .expect("Save failed");

        let content = fs::read_to_string(&temp_path).expect("Read failed");
        let parsed: Value = serde_json::from_str(&content).expect("parse saved project JSON");
        assert_eq!(
            parsed["version"],
            json!(PROJECT_FORMAT_VERSION),
            "Saved project should contain version field"
        );

        // Cleanup
        let _ = fs::remove_file(temp_path);
    }

    #[test]
    fn test_v1_load_does_not_create_backup_and_first_save_backs_up_idempotently() {
        let dir = env::temp_dir().join(format!("r2000_v1_backup_idempotent_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        // Dotted stem ensures `with_extension` bugs cannot corrupt the backup filename.
        let project_path = dir.join("c64_mule.dali.regen2000proj");
        let original_v1_bytes =
            fs::read("tests/6502/rq_intro_01.regen2000proj").expect("read golden v1 fixture bytes");
        fs::write(&project_path, &original_v1_bytes).expect("write v1 project copy");

        let mut app_state = AppState::new();
        let loaded = app_state
            .load_project(&project_path)
            .expect("load v1 project copy");
        assert_eq!(loaded.migrated_from_version, Some(1));

        let expected_backup = dir.join("c64_mule.dali.regen2000proj.v1.bak");
        assert!(
            !expected_backup.exists(),
            "loading a v1 project must remain read-only and not create a backup"
        );

        let save_context = ProjectSaveContext {
            cursor_address: loaded.cursor_address,
            cursor_offset: loaded.cursor_offset,
            hexdump_view_mode: loaded.hexdump_view_mode,
            splitters: app_state.splitters.clone(),
            ..Default::default()
        };

        // First save: upgrades on-disk v1 -> v2 and creates `.v1.bak` byte-for-byte.
        let outcome1 = app_state
            .save_project(save_context.clone(), GlobalConfigUpdate::Skip)
            .expect("first save upgrading v1 -> v2 should succeed");
        let backup1 = outcome1
            .backup
            .as_ref()
            .expect("first save upgrading v1 must report backup metadata");
        assert_eq!(backup1.version, 1);
        assert_eq!(backup1.path, expected_backup);
        assert_eq!(
            fs::read(&expected_backup).expect("read .v1.bak bytes"),
            original_v1_bytes,
            "backup file must be byte-identical to original v1 project"
        );

        let saved_json: Value =
            serde_json::from_str(&fs::read_to_string(&project_path).expect("read upgraded v2"))
                .expect("parse upgraded v2 JSON");
        assert_eq!(saved_json["version"], json!(PROJECT_FORMAT_VERSION));

        // Second save: file on disk is already v2, so no new backup is created.
        let outcome2 = app_state
            .save_project(save_context, GlobalConfigUpdate::Skip)
            .expect("second save of v2 project should succeed");
        assert_eq!(outcome2.backup, None);
        assert!(
            !dir.join("c64_mule.dali.regen2000proj.v1.1.bak").exists(),
            "second save must not create collision backup"
        );
        assert_eq!(
            fs::read(&expected_backup).expect("re-read .v1.bak"),
            original_v1_bytes,
            "original .v1.bak must remain untouched on subsequent saves"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v1_backup_uses_collision_suffix_when_bak_already_exists() {
        let dir = env::temp_dir().join(format!("r2000_v1_backup_collision_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let project_path = dir.join("collision.regen2000proj");
        let v1_json = make_test_json(None); // versionless v1
        fs::write(&project_path, &v1_json).expect("write v1 project");

        let existing_backup = dir.join("collision.regen2000proj.v1.bak");
        let sentinel = b"keep-existing-sentinel-backup";
        fs::write(&existing_backup, sentinel).expect("write sentinel .v1.bak");

        let mut app_state = AppState::new();
        app_state
            .load_project(&project_path)
            .expect("load v1 project");
        let outcome = app_state
            .save_project(ProjectSaveContext::default(), GlobalConfigUpdate::Skip)
            .expect("save should pick collision-safe .v1.1.bak");

        let expected_collision_backup = dir.join("collision.regen2000proj.v1.1.bak");
        let backup = outcome
            .backup
            .as_ref()
            .expect("collision save must report backup metadata");
        assert_eq!(backup.version, 1);
        assert_eq!(backup.path, expected_collision_backup);
        assert_eq!(
            fs::read(&existing_backup).expect("read sentinel .v1.bak"),
            sentinel,
            "existing .v1.bak must never be overwritten"
        );
        assert_eq!(
            fs::read_to_string(&expected_collision_backup).expect("read .v1.1.bak"),
            v1_json,
            ".v1.1.bak must contain the exact original v1 bytes"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_save_as_over_existing_v1_file_backs_up_target() {
        let dir = env::temp_dir().join(format!("r2000_save_as_over_v1_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let target_path = dir.join("target.regen2000proj");
        let existing_v1 = make_test_json(Some(1));
        fs::write(&target_path, &existing_v1).expect("write pre-existing v1 target");

        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0x60];
        app_state.block_types = vec![BlockType::Code];
        app_state.project_path = Some(target_path);

        let outcome = app_state
            .save_project(ProjectSaveContext::default(), GlobalConfigUpdate::Skip)
            .expect("Save As over existing v1 file should succeed");

        let expected_backup = dir.join("target.regen2000proj.v1.bak");
        let backup = outcome
            .backup
            .as_ref()
            .expect("Save As over v1 must report backup metadata");
        assert_eq!(backup.version, 1);
        assert_eq!(backup.path, expected_backup);
        assert_eq!(
            fs::read_to_string(&expected_backup).expect("read backup of overwritten v1"),
            existing_v1
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_v1_backup_failure_aborts_save_and_preserves_original_file() {
        let dir = env::temp_dir().join(format!("r2000_v1_backup_fail_closed_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");

        let project_path = dir.join("readonly_dir_proj.regen2000proj");
        let v1_json = make_test_json(Some(1));
        fs::write(&project_path, &v1_json).expect("write v1 project");

        let mut app_state = AppState::new();
        app_state
            .load_project(&project_path)
            .expect("load v1 project before locking directory");

        // Make parent directory read-only so creating `.v1.bak` fails.
        fs::set_permissions(&dir, Permissions::from_mode(0o555)).expect("set directory read-only");

        // If running as root, OS bypasses 0o555 write restriction; skip gracefully.
        let probe_path = dir.join(".root_probe");
        let can_bypass = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
            .is_ok();
        if can_bypass {
            let _ = fs::remove_file(&probe_path);
            let _ = fs::set_permissions(&dir, Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&dir);
            return;
        }

        let err = app_state
            .save_project(ProjectSaveContext::default(), GlobalConfigUpdate::Skip)
            .expect_err("save_project must fail closed when backup creation fails");

        // Restore permissions immediately so cleanup always succeeds even if assertions fail.
        let _ = fs::set_permissions(&dir, Permissions::from_mode(0o755));

        match err {
            CoreError::Project(ProjectError::BackupFailed { backup_path, .. }) => {
                assert_eq!(
                    backup_path,
                    dir.join("readonly_dir_proj.regen2000proj.v1.bak")
                );
            }
            other => panic!("Expected ProjectError::BackupFailed, got {other:?}"),
        }

        assert_eq!(
            fs::read_to_string(&project_path).expect("read original v1 after failed save"),
            v1_json,
            "original v1 file must remain untouched when backup fails"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
