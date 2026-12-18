//! Integration tests for loading `6502bench` `SourceGen` `.dis65` project files.

#![allow(clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests {
    use regenerator2000_core::state::{Addr, AppState};
    use regenerator2000_core::utils;
    use std::env;
    use std::fs;

    #[test]
    fn test_load_dis65_dynamic() {
        let mut app_state = AppState::new();

        // Create dummy binary
        let binary_data = vec![0xEA; 100]; // 100 bytes of NOP
        let crc = utils::calculate_crc32(&binary_data);

        let temp_dir = env::temp_dir();
        let binary_path = temp_dir.join("test_dynamic");
        fs::write(&binary_path, &binary_data).expect("write dummy binary fixture");

        let dis65_json = format!(
            r#"### 6502bench SourceGen dis65 v1.0 ###
{{
  "_ContentVersion": 3,
  "FileDataLength": {len},
  "FileDataCrc32": {crc},
  "ProjectProps": {{
    "CpuName": "6502"
  }},
  "AddressMap": [
    {{
      "Offset": 0,
      "Addr": 4096
    }}
  ],
  "TypeHints": [
    {{
      "Low": 0,
      "High": 99,
      "Hint": "Code"
    }}
  ],
  "Comments": {{
    "10": "Test comment"
  }},
  "LongComments": {{
    "20": {{
      "Text": "Test long comment"
    }}
  }},
  "UserLabels": {{
    "50": {{
      "Label": "my_label",
      "Value": 4146,
      "Source": "User",
      "Type": "LocalOrGlobalAddr"
    }}
  }}
}}
"#,
            len = binary_data.len(),
            crc = crc
        );

        let dis65_path = temp_dir.join("test_dynamic.dis65");
        fs::write(&dis65_path, dis65_json).expect("write .dis65 test fixture");

        app_state
            .load_file(dis65_path.clone())
            .expect("Failed to load .dis65 file");

        // Verify origin
        assert_eq!(app_state.origin().0, 4096);

        // Verify labels
        let label = app_state
            .labels
            .get(&app_state.addr_to_location_fallback(Addr(4146)))
            .expect("label at 4146 should be loaded from .dis65");
        assert_eq!(
            label.first().expect("label list should be non-empty").name,
            "my_label"
        );

        // Verify side comments
        let comment = app_state
            .annotations
            .get(app_state.addr_to_location_fallback(Addr(4106)))
            .and_then(|e| e.user_side_comment.as_deref())
            .expect("side comment at 4106 should be loaded from .dis65");
        assert_eq!(comment, "Test comment");

        // Cleanup
        let _ = fs::remove_file(binary_path);
        let _ = fs::remove_file(dis65_path);
    }
    #[test]
    fn test_load_dis65_bom() {
        let mut app_state = AppState::new();

        let binary_data = vec![0xEA; 100];
        let crc = utils::calculate_crc32(&binary_data);

        let temp_dir = env::temp_dir();
        let binary_path = temp_dir.join("test_bom");
        fs::write(&binary_path, &binary_data).expect("write BOM test dummy binary");

        let dis65_json = format!(
            "\u{FEFF}### 6502bench SourceGen dis65 v1.0 ###\n\
{{
  \"_ContentVersion\": 3,
  \"FileDataLength\": {len},
  \"FileDataCrc32\": {crc},
  \"ProjectProps\": {{
    \"CpuName\": \"6502\"
  }},
  \"AddressMap\": [
    {{
      \"Offset\": 0,
      \"Addr\": 4096
    }}
  ],
  \"TypeHints\": [],
  \"Comments\": {{}},
  \"LongComments\": {{}},
  \"UserLabels\": {{}}
}}
",
            len = binary_data.len(),
            crc = crc
        );

        let dis65_path = temp_dir.join("test_bom.dis65");
        fs::write(&dis65_path, dis65_json).expect("write BOM .dis65 fixture");

        let res = app_state.load_file(dis65_path.clone());

        let dispatch_loc = app_state.addr_to_location_fallback(Addr(7536));
        let loop_loc = app_state.addr_to_location_fallback(Addr(7538));

        println!("Labels at 7536: {:?}", app_state.labels.get(&dispatch_loc));
        println!("Labels at 7538: {:?}", app_state.labels.get(&loop_loc));
        println!(
            "Xrefs to 7536: {:?}",
            app_state.cross_refs.get(&dispatch_loc)
        );
        println!("Xrefs to 7538: {:?}", app_state.cross_refs.get(&loop_loc));

        res.expect("Failed to load .dis65 with BOM");

        let _ = fs::remove_file(binary_path);
        let _ = fs::remove_file(dis65_path);
    }
}
