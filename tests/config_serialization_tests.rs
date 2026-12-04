#![allow(clippy::expect_used, clippy::panic)]
//! Config serialization tests.
//!
//! Verifies that `SystemConfig` serializes/deserializes correctly,
//! handles missing fields with defaults, and survives round-trips.
use regenerator2000_core::config::SystemConfig;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn default_config_values() {
    let config = SystemConfig::default();
    assert!(config.open_last_project);
    assert!(config.last_project_path.is_none());
    assert_eq!(config.theme, "Dracula");
    assert!(config.sync_blocks_view);
    assert!(config.sync_hex_dump);
    assert!(!config.sync_charset_view);
    assert!(!config.sync_sprites_view);
    assert!(!config.sync_bitmap_view);
    assert!(
        (config.entropy_threshold - SystemConfig::DEFAULT_ENTROPY_THRESHOLD).abs() < f32::EPSILON
    );
    assert!(config.recent_projects.is_empty());
    assert!(config.check_for_updates);
}

#[test]
fn serialize_deserialize_roundtrip_toml() {
    let config = SystemConfig {
        theme: "Nord".to_string(),
        open_last_project: false,
        last_project_path: Some(PathBuf::from("/tmp/test.regen2000proj")),
        sync_charset_view: true,
        entropy_threshold: 6.0,
        recent_projects: vec![
            PathBuf::from("/tmp/a.regen2000proj"),
            PathBuf::from("/tmp/b.regen2000proj"),
        ],
        check_for_updates: false,
        ..Default::default()
    };

    let toml_str = toml::to_string_pretty(&config).expect("serialize SystemConfig to TOML");
    let deserialized: SystemConfig =
        toml::from_str(&toml_str).expect("deserialize SystemConfig from TOML");

    assert_eq!(deserialized.theme, "Nord");
    assert!(!deserialized.open_last_project);
    assert_eq!(
        deserialized.last_project_path,
        Some(PathBuf::from("/tmp/test.regen2000proj"))
    );
    assert!(deserialized.sync_charset_view);
    assert!((deserialized.entropy_threshold - 6.0).abs() < f32::EPSILON);
    assert_eq!(deserialized.recent_projects.len(), 2);
    assert!(!deserialized.check_for_updates);
}

#[test]
fn missing_fields_use_defaults() {
    // Simulate an old config file that only has basic fields
    let json = r#"{
        "open_last_project": true,
        "last_project_path": null
    }"#;
    let config: SystemConfig =
        serde_json::from_str(json).expect("deserialize partial SystemConfig JSON");
    assert_eq!(config.theme, "Dracula");
    assert!(config.sync_blocks_view);
    assert!(config.sync_hex_dump);
    assert!(!config.sync_charset_view);
    assert!(!config.sync_sprites_view);
    assert!(!config.sync_bitmap_view);
    assert!(
        (config.entropy_threshold - SystemConfig::DEFAULT_ENTROPY_THRESHOLD).abs() < f32::EPSILON
    );
    assert!(config.recent_projects.is_empty());
    assert!(config.check_for_updates);
}

#[test]
fn unknown_fields_are_ignored() {
    let json = r#"{
        "open_last_project": true,
        "last_project_path": null,
        "some_future_field": 42,
        "another_unknown": "hello"
    }"#;
    // Should not panic — serde ignores unknown fields by default
    let config: SystemConfig =
        serde_json::from_str(json).expect("deserialize SystemConfig JSON with unknown fields");
    assert!(config.open_last_project);
}

#[test]
fn config_path_override_is_not_serialized() {
    let config = SystemConfig {
        config_path_override: Some(PathBuf::from("/tmp/override.toml")),
        ..Default::default()
    };

    let toml_str = toml::to_string(&config).expect("serialize SystemConfig with override path");
    assert!(
        !toml_str.contains("config_path_override"),
        "config_path_override should be skipped in serialization"
    );

    // And deserialization should set it to None
    let deserialized: SystemConfig =
        toml::from_str(&toml_str).expect("deserialize SystemConfig without override path");
    assert!(deserialized.config_path_override.is_none());
}

#[test]
fn save_and_load_with_override_path() {
    let unique_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = env::temp_dir().join(format!("r2000_config_test_{unique_id}"));
    let _ = fs::create_dir_all(&dir);
    let config_path = dir.join("test_config.toml");

    let config = SystemConfig {
        config_path_override: Some(config_path.clone()),
        theme: "Monokai".to_string(),
        open_last_project: false,
        ..Default::default()
    };

    config.save().expect("save SystemConfig to override path");

    // Read back and verify — save() now writes TOML
    let data = fs::read_to_string(&config_path).expect("read saved config TOML");
    let loaded: SystemConfig = toml::from_str(&data).expect("parse saved config TOML");
    assert_eq!(loaded.theme, "Monokai");
    assert!(!loaded.open_last_project);

    // Cleanup
    let _ = fs::remove_file(&config_path);
    let _ = fs::remove_dir(&dir);
}

#[test]
fn add_recent_project_deduplicates() {
    let mut config = SystemConfig::default();
    let path = env::temp_dir().join("dup_test.regen2000proj");

    config.add_recent_project(path.clone());
    config.add_recent_project(path.clone());
    config.add_recent_project(path);

    // Should only appear once
    assert_eq!(config.recent_projects.len(), 1);
}

#[test]
fn add_recent_project_keeps_most_recent_first() {
    let mut config = SystemConfig::default();
    let path_a = env::temp_dir().join("a.regen2000proj");
    let path_b = env::temp_dir().join("b.regen2000proj");

    config.add_recent_project(path_a);
    config.add_recent_project(path_b.clone());

    // Most recently added should be first
    assert_eq!(
        config.recent_projects[0],
        fs::canonicalize(&path_b).unwrap_or(path_b)
    );
}

#[test]
fn add_recent_project_truncates_at_20() {
    let mut config = SystemConfig::default();
    for i in 0..25 {
        let path = env::temp_dir().join(format!("proj_{i}.regen2000proj"));
        config.add_recent_project(path);
    }
    assert!(config.recent_projects.len() <= 20);
}

#[test]
fn remove_recent_project() {
    let mut config = SystemConfig::default();
    let path = env::temp_dir().join("remove_test.regen2000proj");
    config.add_recent_project(path.clone());
    assert!(!config.recent_projects.is_empty());

    config.remove_recent_project(&path);
    assert!(config.recent_projects.is_empty());
}

#[test]
fn add_recent_project_filters_non_regen2000proj() {
    let mut config = SystemConfig::default();
    let path_proj = env::temp_dir().join("test.regen2000proj");
    let path_dis = env::temp_dir().join("test.dis65");

    config.add_recent_project(path_proj.clone());
    config.add_recent_project(path_dis);

    // Should only contain the .regen2000proj file
    assert_eq!(config.recent_projects.len(), 1);
    assert_eq!(
        config.recent_projects[0],
        fs::canonicalize(&path_proj).unwrap_or(path_proj)
    );
}

#[test]
fn clean_recent_projects_filters_non_regen2000proj() {
    let mut config = SystemConfig {
        recent_projects: vec![
            PathBuf::from("/tmp/a.regen2000proj"),
            PathBuf::from("/tmp/b.dis65"),
            PathBuf::from("/tmp/c.regen2000proj"),
        ],
        ..Default::default()
    };

    config.clean_recent_projects();

    assert_eq!(config.recent_projects.len(), 2);
    assert_eq!(
        config.recent_projects[0],
        PathBuf::from("/tmp/a.regen2000proj")
    );
    assert_eq!(
        config.recent_projects[1],
        PathBuf::from("/tmp/c.regen2000proj")
    );
}

#[test]
fn corrupted_toml_does_not_crash_load() {
    // SystemConfig::load() reads from the config directory,
    // so we test the TOML parsing directly
    let bad_toml = "this is [[[not valid toml";
    let result = toml::from_str::<SystemConfig>(bad_toml);
    assert!(result.is_err());
}

#[test]
fn corrupted_json_does_not_crash_legacy_load() {
    // Legacy JSON parsing should also handle corruption
    let bad_json = "{ this is not valid json }}}}}";
    let result = serde_json::from_str::<SystemConfig>(bad_json);
    assert!(result.is_err());
}

#[test]
fn entropy_threshold_serialization() {
    let config = SystemConfig {
        entropy_threshold: 5.25,
        ..Default::default()
    };

    let toml_str = toml::to_string(&config).expect("serialize entropy_threshold to TOML");
    let loaded: SystemConfig =
        toml::from_str(&toml_str).expect("deserialize entropy_threshold from TOML");
    assert!((loaded.entropy_threshold - 5.25).abs() < f32::EPSILON);
}
