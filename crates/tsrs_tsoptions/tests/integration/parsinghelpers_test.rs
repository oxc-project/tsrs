use tsrs_core::CompilerOptions;
use tsrs_core::tspath::Path;
use tsrs_diagnostics as diagnostics;

use tsrs_tsoptions::commandlineoption::CompilerOptionsValue;
use tsrs_tsoptions::parsinghelpers::{
    for_each_compiler_options_field, parse_compiler_options_worker,
};
use tsrs_tsoptions::tsconfigparsing::{
    new_tsconfig_source_file_from_file_path, parse_config, parse_config_file_text_to_json,
};
use tsrs_tsoptions::tsoptionstest::new_vfs_parse_config_host;

#[test]
fn test_parse_config_circularity_preserves_raw() {
    const FILE_NAME: &str = "/project/tsconfig.json";
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let path = Path::new(FILE_NAME);
    let host = new_vfs_parse_config_host(&[], "/project", true /*useCaseSensitiveFileNames*/);
    for text in ["{}", r#"{"customSetting":true,"files":["index.ts"]}"#] {
        for from_source in [false, true] {
            let (value, errors) = parse_config_file_text_to_json(db, FILE_NAME, path.clone(), text);
            assert_eq!(errors.len(), 0);
            let CompilerOptionsValue::Object(raw) = &value else { panic!("not an object") };
            let mut input = Some(raw.clone());
            let mut source = None;
            if from_source {
                input = None;
                source = Some(new_tsconfig_source_file_from_file_path(
                    db,
                    FILE_NAME,
                    path.clone(),
                    text,
                ));
            }
            let (got, errors) = parse_config(
                db,
                input,
                source,
                &host,
                "/project",
                FILE_NAME,
                std::slice::from_ref(&path),
                None,
            );
            assert_eq!(errors.len(), 1, "{text} source={from_source}");
            assert_eq!(
                errors[0].code(),
                diagnostics::CIRCULARITY_DETECTED_WHILE_RESOLVING_CONFIGURATION_COLON_0.code()
            );
            assert_eq!(
                errors[0].message_args(),
                ["/project/tsconfig.json -> /project/tsconfig.json"]
            );
            assert_eq!(got.raw, value, "{text} source={from_source}");
        }
    }
}

#[test]
fn test_parse_compiler_option_no_missing_fields() {
    let mut missing_keys: Vec<&str> = Vec::new();
    macro_rules! check {
        ($($field:ident: $json:literal,)*) => {
            $(
                let mut co = CompilerOptions::default();
                // Go passes the field's zero value; a float is accepted by every value parser.
                if !parse_compiler_options_worker($json, &CompilerOptionsValue::Float(0.0), &mut co) {
                    missing_keys.push($json);
                }
            )*
        };
    }
    for_each_compiler_options_field!(check);
    assert!(
        missing_keys.is_empty(),
        "The following keys are missing entries in the ParseCompilerOptions switch statement:\n{missing_keys:?}"
    );
}
