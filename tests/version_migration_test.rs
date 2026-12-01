#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests {
    use regenerator2000_core::state::{
        Addr, AddressRegion, AppState, BlockType, ExternalSpace, GlobalConfigUpdate, Label,
        LabelKind, LabelType, Location, OffsetRadix, PROJECT_FORMAT_VERSION, ProjectSaveContext,
        RegionId, RegionKind, SymbolicOffset, SymbolicOffsetBase, TargetSpace,
        encode_raw_data_to_base64,
    };
    use serde_json::{Value, json};
    use std::env;
    use std::fs;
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
        let result = app_state.load_project(path.clone());
        assert!(
            result.is_ok(),
            "Should load project without version field: {:?}",
            result.err()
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
            reloaded
                .load_project(&out_path)
                .unwrap_or_else(|e| panic!("failed to reload v2 {fixture}: {e}"));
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

        let mut path = std::env::temp_dir();
        path.push(format!(
            "test_v2_multi_region_roundtrip_{}.regen2000proj",
            std::process::id()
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
}
