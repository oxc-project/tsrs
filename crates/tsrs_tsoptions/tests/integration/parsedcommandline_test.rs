use tsrs_core::tspath;

use tsrs_tsoptions::tsconfigparsing::{
    new_tsconfig_source_file_from_file_path, parse_json_source_file_config_file_content,
};
use tsrs_tsoptions::tsoptionstest::new_vfs_parse_config_host;

// TestParsedCommandLine/"CommonSourceDirectory does not mutate errors".
#[test]
fn common_source_directory_does_not_mutate_errors() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    // "other/outside.ts" is not under rootDir, so computing the common source
    // directory must not append a "not under rootDir" diagnostic to Errors.
    let config_text = r#"{
					"compilerOptions": {
						"rootDir": "./src"
					},
					"files": ["src/index.ts", "other/outside.ts"]
				}"#;
    let host = new_vfs_parse_config_host(
        &[("/dev/src/index.ts", ""), ("/dev/other/outside.ts", "")],
        "/dev",
        true, /*useCaseSensitiveFileNames*/
    );
    let parsed_command_line = parse_json_source_file_config_file_content(
        db,
        new_tsconfig_source_file_from_file_path(
            db,
            "/dev/tsconfig.json",
            tspath::to_path("/dev/tsconfig.json", "/dev", true /*useCaseSensitiveFileNames*/),
            config_text,
        ),
        &host,
        "/dev",
        None,
        None,
        "/dev/tsconfig.json",
        &[],
        None,
    );

    let initial_errors_len = parsed_command_line.errors.len();
    let initial_config_file_parsing_diagnostics_len =
        parsed_command_line.get_config_file_parsing_diagnostics().len();
    let common_dir = parsed_command_line.common_source_directory();
    assert_eq!(common_dir, "/dev/src/");
    assert_eq!(parsed_command_line.errors.len(), initial_errors_len);
    assert_eq!(
        parsed_command_line.get_config_file_parsing_diagnostics().len(),
        initial_config_file_parsing_diagnostics_len
    );
}
