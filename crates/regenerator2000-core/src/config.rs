//! User preferences and application-wide configuration persistence.

use crate::utils::{self, PetsciiGlyphSet};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// User preference for PETSCII graphics rendering in the Hex Dump view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PetsciiGlyphPreference {
    /// Detect terminal support for Unicode 13.0 *Symbols for Legacy Computing* automatically.
    #[default]
    Auto,
    /// Always emit Unicode 13.0 *Symbols for Legacy Computing* (`U+1FB70–U+1FB99`) glyphs.
    Unicode13,
    /// Always fall back to Basic Multilingual Plane (`U+0000–U+FFFF`) glyphs.
    BmpFallback,
}

impl PetsciiGlyphPreference {
    /// Resolves this preference into a concrete [`PetsciiGlyphSet`] using `detected`
    /// when set to [`Self::Auto`].
    #[must_use]
    pub fn resolve(self, detected: PetsciiGlyphSet) -> PetsciiGlyphSet {
        match self {
            Self::Auto => detected,
            Self::Unicode13 => PetsciiGlyphSet::Unicode13,
            Self::BmpFallback => PetsciiGlyphSet::BmpFallback,
        }
    }

    /// Returns the human-readable display label for settings dialogs.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Unicode13 => "Unicode 13",
            Self::BmpFallback => "BMP Fallback",
        }
    }

    /// Advances to the next glyph preference variant, wrapping around.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Unicode13,
            Self::Unicode13 => Self::BmpFallback,
            Self::BmpFallback => Self::Auto,
        }
    }

    /// Moves to the previous glyph preference variant, wrapping around.
    #[must_use]
    pub fn prev(self) -> Self {
        match self {
            Self::Auto => Self::BmpFallback,
            Self::Unicode13 => Self::Auto,
            Self::BmpFallback => Self::Unicode13,
        }
    }
}

impl fmt::Display for PetsciiGlyphPreference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Stores persistent user preferences and recent project paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemConfig {
    /// Reopens the most recently saved project on startup when `true`.
    #[serde(default = "default_true")]
    pub open_last_project: bool,
    /// Path to the most recently saved project file.
    #[serde(default)]
    pub last_project_path: Option<PathBuf>,
    /// Name of the active UI color theme.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Synchronizes the Blocks view selection with the disassembly cursor when `true`.
    #[serde(default = "default_true")]
    pub sync_blocks_view: bool,
    /// Synchronizes the Hex Dump cursor with the disassembly cursor when `true`.
    #[serde(default = "default_true")]
    pub sync_hex_dump: bool,
    /// Synchronizes the Charset view cursor with the disassembly cursor when `true`.
    #[serde(default = "default_false")]
    pub sync_charset_view: bool,
    /// Synchronizes the Sprites view cursor with the disassembly cursor when `true`.
    #[serde(default = "default_false")]
    pub sync_sprites_view: bool,
    /// Synchronizes the Bitmap view cursor with the disassembly cursor when `true`.
    #[serde(default = "default_false")]
    pub sync_bitmap_view: bool,
    /// Shannon entropy threshold above which a binary triggers a packed-file warning.
    #[serde(default = "default_entropy_threshold")]
    pub entropy_threshold: f32,
    /// Optional path that overrides the default user configuration file location.
    #[serde(skip)]
    pub config_path_override: Option<PathBuf>,
    /// When `true`, [`SystemConfig::save`] becomes a no-op so headless/test runs never touch disk.
    #[serde(skip)]
    pub disable_persistence: bool,
    /// Ordered list of recently opened `.regen2000proj` file paths (newest first).
    #[serde(default)]
    pub recent_projects: Vec<PathBuf>,
    /// Checks for newer application releases on startup when `true`.
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    /// Initializes newly loaded binary regions as `Undefined` instead of `DataByte` when `true`.
    #[serde(default = "default_true")]
    pub default_is_unexplored: bool,
    /// Most recently used VICE binary monitor `host:port` endpoint.
    #[serde(default)]
    pub last_vice_address: Option<String>,
    /// Glyph rendering mode for PETSCII graphics in the Hex Dump view (`Auto`, `Unicode13`, or `BmpFallback`).
    #[serde(default)]
    pub petscii_glyph_mode: PetsciiGlyphPreference,
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_theme() -> String {
    "Dracula".to_string()
}

impl SystemConfig {
    /// Default Shannon entropy threshold used to detect packed or compressed binaries.
    pub const DEFAULT_ENTROPY_THRESHOLD: f32 = 7.4;
}

fn default_entropy_threshold() -> f32 {
    SystemConfig::DEFAULT_ENTROPY_THRESHOLD
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            open_last_project: true,
            last_project_path: None,
            theme: default_theme(),
            sync_blocks_view: true,
            sync_hex_dump: true,
            sync_charset_view: false,
            sync_sprites_view: false,
            sync_bitmap_view: false,
            entropy_threshold: Self::DEFAULT_ENTROPY_THRESHOLD,
            config_path_override: None,
            disable_persistence: false,
            recent_projects: Vec::new(),
            check_for_updates: true,
            default_is_unexplored: true,
            last_vice_address: None,
            petscii_glyph_mode: PetsciiGlyphPreference::default(),
        }
    }
}

impl SystemConfig {
    /// Inserts a `.regen2000proj` path at the front of `recent_projects` and caps the list at 20 entries.
    pub fn add_recent_project(&mut self, path: PathBuf) {
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("regen2000proj"))
        {
            return;
        }
        let canon = fs::canonicalize(&path).unwrap_or(path);
        self.recent_projects.retain(|p| p != &canon);
        self.recent_projects.insert(0, canon);
        self.recent_projects.truncate(20);
    }

    /// Removes `path` from `recent_projects`, matching both the raw and canonicalized path.
    pub fn remove_recent_project(&mut self, path: &Path) {
        let canon = fs::canonicalize(path).ok();
        self.recent_projects
            .retain(|p| p.as_path() != path && canon.as_ref().is_none_or(|c| p != c));
    }

    /// Removes any entry from `recent_projects` that does not have the `.regen2000proj` extension.
    pub fn clean_recent_projects(&mut self) {
        self.recent_projects.retain(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("regen2000proj"))
        });
    }

    /// Loads the user configuration from disk, or returns [`SystemConfig::default`] when no valid file exists.
    #[must_use]
    pub fn load() -> Self {
        let Some(proj_dirs) = ProjectDirs::from("", "", "regenerator2000") else {
            return Self::default();
        };
        Self::load_from_dir(proj_dirs.config_dir())
    }

    /// Loads the user configuration from `config_dir`, migrating legacy `config.json` if present,
    /// or returns [`SystemConfig::default`] when no valid file exists.
    #[must_use]
    pub(crate) fn load_from_dir(config_dir: &Path) -> Self {
        // Read config.toml first.
        let toml_path = config_dir.join("config.toml");
        if toml_path.exists() {
            match fs::read_to_string(&toml_path) {
                Ok(data) => match toml::from_str::<Self>(&data) {
                    Ok(mut config) => {
                        config.clean_recent_projects();
                        return config;
                    }
                    Err(e) => {
                        let backup_path = toml_path.with_extension("toml.bak");
                        let _ = fs::copy(&toml_path, &backup_path);
                        log::error!(
                            "Failed to parse config file: {}. Backed up to {:?}. Error: {}",
                            toml_path.display(),
                            backup_path,
                            e
                        );
                    }
                },
                Err(e) => {
                    let backup_path = toml_path.with_extension("toml.bak");
                    let _ = fs::copy(&toml_path, &backup_path);
                    log::error!(
                        "Failed to read config file: {}. Backed up to {:?}. Error: {}",
                        toml_path.display(),
                        backup_path,
                        e
                    );
                }
            }
        }

        // Fall back to legacy config.json and migrate it to config.toml.
        let json_path = config_dir.join("config.json");
        if json_path.exists() {
            match fs::read_to_string(&json_path) {
                Ok(data) => match serde_json::from_str::<Self>(&data) {
                    Ok(mut config) => {
                        config.clean_recent_projects();
                        if config.save_to_path(&toml_path).is_ok() {
                            let _ = fs::remove_file(&json_path);
                            log::info!(
                                "Migrated config from {} to {}",
                                json_path.display(),
                                toml_path.display()
                            );
                        }
                        return config;
                    }
                    Err(e) => {
                        let backup_path = json_path.with_extension("json.bak");
                        let _ = fs::copy(&json_path, &backup_path);
                        log::error!(
                            "Failed to parse legacy config file: {}. Backed up to {:?}. Error: {}",
                            json_path.display(),
                            backup_path,
                            e
                        );
                    }
                },
                Err(e) => {
                    let backup_path = json_path.with_extension("json.bak");
                    let _ = fs::copy(&json_path, &backup_path);
                    log::error!(
                        "Failed to read legacy config file: {}. Backed up to {:?}. Error: {}",
                        json_path.display(),
                        backup_path,
                        e
                    );
                }
            }
        }

        Self::default()
    }

    /// Saves the configuration as TOML to `config_path_override` or the default user config directory.
    ///
    /// # Errors
    ///
    /// Returns an error if no target configuration directory can be resolved, TOML serialization fails,
    /// the parent directory cannot be created, or the configuration file cannot be written.
    pub fn save(&self) -> anyhow::Result<()> {
        if self.disable_persistence {
            return Ok(());
        }
        let target_path = if let Some(path) = &self.config_path_override {
            path.clone()
        } else if let Some(proj_dirs) = ProjectDirs::from("", "", "regenerator2000") {
            proj_dirs.config_dir().join("config.toml")
        } else {
            anyhow::bail!("Could not determine user config directory");
        };
        self.save_to_path(&target_path)
    }

    /// Atomically writes this configuration as TOML to `target_path`.
    fn save_to_path(&self, target_path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let data = toml::to_string_pretty(self)?;
        utils::write_file_atomically(target_path, data.as_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process;

    #[test]
    fn test_recent_projects_filtering_dedup_and_cap() {
        let mut config = SystemConfig::default();

        // Ignore non-project extensions.
        config.add_recent_project(PathBuf::from("/tmp/demo.prg"));
        assert!(config.recent_projects.is_empty());

        // Add 25 valid project paths and verify the 20-item cap and MRU ordering.
        for i in 0..25 {
            config.add_recent_project(PathBuf::from(format!("/tmp/proj_{i}.regen2000proj")));
        }
        assert_eq!(config.recent_projects.len(), 20);
        assert_eq!(
            config.recent_projects[0],
            PathBuf::from("/tmp/proj_24.regen2000proj")
        );

        // Re-adding an existing path moves it to index 0 without duplicating.
        let existing = PathBuf::from("/tmp/proj_10.regen2000proj");
        config.add_recent_project(existing.clone());
        assert_eq!(config.recent_projects.len(), 20);
        assert_eq!(config.recent_projects[0], existing);

        // Removing the path deletes it even when the file does not exist on disk.
        config.remove_recent_project(&existing);
        assert!(!config.recent_projects.contains(&existing));
    }

    #[test]
    fn test_save_to_override_path_and_clean_recent_projects() {
        let temp_dir = env::temp_dir().join(format!("r2000_cfg_test_{}", process::id()));
        let override_path = temp_dir.join("nested").join("config.toml");

        let config = SystemConfig {
            config_path_override: Some(override_path.clone()),
            recent_projects: vec![
                PathBuf::from("/tmp/valid.regen2000proj"),
                PathBuf::from("/tmp/invalid.prg"),
            ],
            last_vice_address: Some("127.0.0.1:6510".to_string()),
            ..SystemConfig::default()
        };

        config.save().expect("test config should save");
        let saved =
            fs::read_to_string(&override_path).expect("saved config file should be readable");
        let mut loaded: SystemConfig =
            toml::from_str(&saved).expect("saved config TOML should parse");
        loaded.clean_recent_projects();

        assert_eq!(
            loaded.recent_projects,
            vec![PathBuf::from("/tmp/valid.regen2000proj")]
        );
        assert_eq!(loaded.last_vice_address.as_deref(), Some("127.0.0.1:6510"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    fn make_temp_dir(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("r2000_cfg_{name}_{}_{id}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp config test dir");
        dir
    }

    #[test]
    fn test_minimal_toml_parses_with_open_last_project_default_true() {
        let dir = make_temp_dir("minimal");
        fs::write(dir.join("config.toml"), "theme = \"Nord\"\n")
            .expect("write minimal config.toml");

        let loaded = SystemConfig::load_from_dir(&dir);
        assert_eq!(loaded.theme, "Nord");
        assert!(loaded.open_last_project);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_corrupt_toml_backs_up_and_returns_defaults() {
        let dir = make_temp_dir("corrupt");
        fs::write(dir.join("config.toml"), "theme = [unclosed\n").expect("write corrupt toml");

        let loaded = SystemConfig::load_from_dir(&dir);
        assert_eq!(loaded.theme, "Dracula");
        assert!(loaded.open_last_project);
        assert!(dir.join("config.toml.bak").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_non_utf8_toml_backs_up_and_returns_defaults() {
        let dir = make_temp_dir("non_utf8");
        fs::write(dir.join("config.toml"), [0xFFu8, 0xFEu8]).expect("write non-utf8 toml");

        let loaded = SystemConfig::load_from_dir(&dir);
        assert_eq!(loaded.theme, "Dracula");
        assert!(loaded.open_last_project);
        assert!(dir.join("config.toml.bak").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_legacy_json_migrates_to_toml_and_removes_json() {
        let dir = make_temp_dir("migrate");
        let legacy = SystemConfig {
            theme: "Monokai".to_string(),
            open_last_project: false,
            ..SystemConfig::default()
        };
        let json = serde_json::to_string_pretty(&legacy).expect("serialize legacy json");
        fs::write(dir.join("config.json"), json).expect("write config.json");

        let loaded = SystemConfig::load_from_dir(&dir);
        assert_eq!(loaded.theme, "Monokai");
        assert!(!loaded.open_last_project);
        assert!(dir.join("config.toml").exists());
        assert!(!dir.join("config.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_save_writes_atomically_with_no_leftover_tmp_files() {
        let dir = make_temp_dir("atomic_save");
        let target = dir.join("config.toml");
        let config = SystemConfig {
            config_path_override: Some(target.clone()),
            theme: "Gruvbox".to_string(),
            ..SystemConfig::default()
        };

        config.save().expect("save config atomically");
        assert!(target.exists());
        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read config test dir")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tmp"))
            .collect();
        assert!(
            entries.is_empty(),
            "leftover .tmp files found after save: {entries:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_recent_projects_accepts_uppercase_extension() {
        let mut config = SystemConfig::default();
        let upper = PathBuf::from("/tmp/DEMO.REGEN2000PROJ");
        config.add_recent_project(upper.clone());
        assert_eq!(config.recent_projects.len(), 1);
        assert_eq!(config.recent_projects[0], upper);

        config.clean_recent_projects();
        assert_eq!(
            config.recent_projects.len(),
            1,
            "clean_recent_projects must keep uppercase .REGEN2000PROJ entries"
        );
    }

    #[test]
    fn test_disable_persistence_skips_disk_writes_and_serialization() {
        let dir = make_temp_dir("disable_persistence");
        let target = dir.join("config.toml");
        let config = SystemConfig {
            config_path_override: Some(target.clone()),
            disable_persistence: true,
            ..SystemConfig::default()
        };

        config
            .save()
            .expect("save with disable_persistence should succeed as no-op");
        assert!(
            !target.exists(),
            "disable_persistence must not create or write config file"
        );

        let serialized = toml::to_string_pretty(&config).expect("serialize config");
        assert!(
            !serialized.contains("disable_persistence"),
            "disable_persistence must be skipped in serialization"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_petscii_glyph_preference_resolve_cycle_and_toml_roundtrip() {
        assert_eq!(
            PetsciiGlyphPreference::Auto.resolve(PetsciiGlyphSet::Unicode13),
            PetsciiGlyphSet::Unicode13
        );
        assert_eq!(
            PetsciiGlyphPreference::Auto.resolve(PetsciiGlyphSet::BmpFallback),
            PetsciiGlyphSet::BmpFallback
        );
        assert_eq!(
            PetsciiGlyphPreference::Unicode13.resolve(PetsciiGlyphSet::BmpFallback),
            PetsciiGlyphSet::Unicode13
        );
        assert_eq!(
            PetsciiGlyphPreference::BmpFallback.resolve(PetsciiGlyphSet::Unicode13),
            PetsciiGlyphSet::BmpFallback
        );

        assert_eq!(
            PetsciiGlyphPreference::Auto.next(),
            PetsciiGlyphPreference::Unicode13
        );
        assert_eq!(
            PetsciiGlyphPreference::Unicode13.next(),
            PetsciiGlyphPreference::BmpFallback
        );
        assert_eq!(
            PetsciiGlyphPreference::BmpFallback.next(),
            PetsciiGlyphPreference::Auto
        );
        assert_eq!(
            PetsciiGlyphPreference::Auto.prev(),
            PetsciiGlyphPreference::BmpFallback
        );

        for mode in [
            PetsciiGlyphPreference::Auto,
            PetsciiGlyphPreference::Unicode13,
            PetsciiGlyphPreference::BmpFallback,
        ] {
            let config = SystemConfig {
                petscii_glyph_mode: mode,
                ..SystemConfig::default()
            };
            let toml_str = toml::to_string(&config).expect("serialize petscii_glyph_mode");
            let loaded: SystemConfig =
                toml::from_str(&toml_str).expect("deserialize petscii_glyph_mode");
            assert_eq!(loaded.petscii_glyph_mode, mode);
        }
    }
}
