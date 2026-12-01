#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests {
    use regenerator2000_core::commands::Command;
    use regenerator2000_core::state::{Addr, AppState, BlockType, Location};

    #[test]
    fn test_bookmark_add_remove() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA; 10];
        app_state.block_types = vec![BlockType::Code; 10];

        let loc = Location::Offset(5);

        // 1. Add Bookmark
        let cmd = Command::SetBookmark {
            location: loc,
            new_name: Some("TestBookmark".to_string()),
            old_name: None,
        };
        cmd.apply(&mut app_state);

        assert!(
            app_state
                .annotations
                .get(loc)
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        assert_eq!(
            app_state
                .annotations
                .get(loc)
                .and_then(|e| e.bookmark.as_deref())
                .unwrap(),
            "TestBookmark"
        );

        // 2. Remove Bookmark
        let cmd_remove = Command::SetBookmark {
            location: loc,
            new_name: None,
            old_name: Some("TestBookmark".to_string()),
        };
        cmd_remove.apply(&mut app_state);

        assert!(
            app_state
                .annotations
                .get(loc)
                .and_then(|e| e.bookmark.as_ref())
                .is_none()
        );

        // 3. Undo Remove
        cmd_remove.undo(&mut app_state);
        assert!(
            app_state
                .annotations
                .get(loc)
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        assert_eq!(
            app_state
                .annotations
                .get(loc)
                .and_then(|e| e.bookmark.as_deref())
                .unwrap(),
            "TestBookmark"
        );
    }

    #[test]
    fn test_bookmark_persistence() {
        let mut app_state = AppState::new();
        let mut path = std::env::temp_dir();
        path.push("test_bookmarks.regen2000proj");
        app_state.project_path = Some(path.clone());

        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA; 10];
        app_state.block_types = vec![BlockType::Code; 10];

        // Add bookmark
        app_state.annotations.update(Location::Offset(2), |e| {
            e.bookmark = Some("MyBookmark".to_string())
        });

        // Save
        let context = regenerator2000_core::state::project::ProjectSaveContext {
            ..Default::default()
        };
        app_state
            .save_project(
                context,
                regenerator2000_core::state::GlobalConfigUpdate::Skip,
            )
            .expect("Save failed");

        // Load
        let mut loaded_state = AppState::new();
        let _data = loaded_state
            .load_project(path.clone())
            .expect("Load failed");

        assert!(
            loaded_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.bookmark.as_ref())
                .is_some()
        );
        assert_eq!(
            loaded_state
                .annotations
                .get(Location::Offset(2))
                .and_then(|e| e.bookmark.as_deref())
                .unwrap(),
            "MyBookmark"
        );

        // Clean up
        let _ = std::fs::remove_file(path);
    }
}
