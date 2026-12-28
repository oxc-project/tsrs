use std::sync::Arc;

use tsrs_core::TypeAcquisition;

use tsrs_tsoptions::contentmappers::{Definition, Manifest, Mapper};
use tsrs_tsoptions::parsedoptions::*;

#[test]
fn type_acquisition_empty_lists_compare_equal() {
    let a = ParsedOptions {
        type_acquisition: Some(TypeAcquisition::default()),
        ..ParsedOptions::default()
    };
    let b = ParsedOptions {
        type_acquisition: Some(TypeAcquisition {
            include: Some(Vec::new()),
            exclude: Some(Vec::new()),
            ..TypeAcquisition::default()
        }),
        ..ParsedOptions::default()
    };
    assert!(a.equals(&b));
    assert!(b.equals(&a));
}

fn mapper() -> Mapper {
    Mapper {
        definition: Definition {
            package: "mapper".to_string(),
            extensions: vec![".vue".to_string()],
            include: Some(vec!["src".to_string()]),
            ..Definition::default()
        },
        manifest: Manifest {
            name: "mapper".to_string(),
            version: "1".to_string(),
            exec: vec!["node".to_string(), "mapper.js".to_string()],
            default_extensions: Some(vec![".vue".to_string()]),
            ..Manifest::default()
        },
        package_directory: "/node_modules/mapper".to_string(),
        ..Mapper::default()
    }
}

fn options_with<'db>(mapper: Mapper) -> ParsedOptions<'db> {
    ParsedOptions { content_mappers: Arc::from(vec![mapper]), ..ParsedOptions::default() }
}

// parsedoptions_test.go:92-93: a config whose only change is a mapper's include, or its manifest's default extension,
// is a different config.
#[test]
fn content_mapper_include_and_manifest_extension_changes_compare_unequal() {
    assert!(options_with(mapper()).equals(&options_with(mapper())));

    let mut include_changed = mapper();
    include_changed.definition.include = Some(vec!["other".to_string()]);
    let mut manifest_extension_changed = mapper();
    manifest_extension_changed.manifest.default_extensions = Some(vec![".other".to_string()]);

    for changed in [include_changed, manifest_extension_changed] {
        let a = options_with(mapper());
        let b = options_with(changed);
        assert!(!a.equals(&b));
        assert!(!b.equals(&a));
        assert!(b.equals(&b));
    }
}
