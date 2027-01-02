// Ports of the invalidation tests in Go's tsoptions/compileroptions_test.go: the generated
// CompilerOptionsAffect* comparisons use value equality for every stored option type.

use std::sync::Arc;

use tsrs_core::collections::OrderedMap;
use tsrs_core::{CompilerOptions, Tristate};
use tsrs_tsoptions::{compiler_options_affect_emit, compiler_options_affect_semantic_diagnostics};

type Paths = Option<Arc<OrderedMap<String, Option<Vec<String>>>>>;

fn strings(entries: &[&str]) -> Vec<String> {
    entries.iter().map(ToString::to_string).collect()
}

fn paths_map(entries: &[(&str, Option<Vec<String>>)]) -> OrderedMap<String, Option<Vec<String>>> {
    entries.iter().map(|(key, value)| ((*key).to_string(), value.clone())).collect()
}

fn assert_comparisons_match_equality(name: &str, values: &[CompilerOptions]) {
    for a in values {
        for b in values {
            let want = !a.equals(b);
            assert_eq!(
                compiler_options_affect_emit(Some(a), Some(b)),
                want,
                "{name}: emit comparison for {a:?} and {b:?}"
            );
            assert_eq!(
                compiler_options_affect_semantic_diagnostics(Some(a), Some(b)),
                want,
                "{name}: diagnostics comparison for {a:?} and {b:?}"
            );
        }
    }
}

// Go TestCompilerOptionInvalidationComparisons
#[test]
fn compiler_option_invalidation_comparisons() {
    let list_fields: [(&str, fn(&mut CompilerOptions, Option<Vec<String>>)); 4] = [
        ("CustomConditions", |options, value| options.custom_conditions = value),
        ("RootDirs", |options, value| options.root_dirs = value),
        ("TypeRoots", |options, value| options.type_roots = value),
        ("Types", |options, value| options.types = value),
    ];
    for (name, set) in list_fields {
        // compilerOptionTestValues: the zero value, an empty slice and a slice of one zero element.
        let mut values: Vec<Option<Vec<String>>> =
            vec![None, Some(Vec::new()), Some(strings(&[""]))];
        for entries in [&["/first", "/second"], &["/first", "/second"], &["/second", "/first"]] {
            values.push(Some(strings(entries)));
        }
        let options: Vec<CompilerOptions> = values
            .into_iter()
            .map(|value| {
                let mut options = CompilerOptions::default();
                set(&mut options, value);
                options
            })
            .collect();
        assert_comparisons_match_equality(name, &options);
    }

    // compilerOptionTestValues for a pointer: nil, then two new empty maps.
    let mut paths: Vec<Paths> =
        vec![None, Some(Arc::new(OrderedMap::default())), Some(Arc::new(OrderedMap::default()))];
    let entries: [Option<Vec<String>>; 4] = [
        None,
        Some(Vec::new()),
        Some(strings(&["first", "second"])),
        Some(strings(&["second", "first"])),
    ];
    for entry in &entries {
        for keys in [["a", "b"], ["b", "a"]] {
            let map = paths_map(&keys.map(|key| (key, entry.clone())));
            paths.push(Some(Arc::new(map.clone())));
            paths.push(Some(Arc::new(map)));
        }
    }
    paths.push(Some(Arc::new(OrderedMap::with_capacity_and_hasher(0, rustc_hash::FxBuildHasher))));
    let options: Vec<CompilerOptions> =
        paths.into_iter().map(|paths| CompilerOptions { paths, ..Default::default() }).collect();
    assert_comparisons_match_equality("Paths", &options);
}

// Go TestCompilerOptionInvalidationPathsBasePath
#[test]
fn compiler_option_invalidation_paths_base_path() {
    let short = paths_map(&[("short", Some(strings(&["./thing.ts"])))]);
    for paths in [None, Some(Arc::new(OrderedMap::default())), Some(Arc::new(short))] {
        let want = paths.as_ref().is_some_and(|paths| !paths.is_empty());
        let a = CompilerOptions {
            paths: paths.clone(),
            paths_base_path: "/first".to_string(),
            ..Default::default()
        };
        let b = CompilerOptions {
            paths: paths.clone(),
            paths_base_path: "/second".to_string(),
            ..Default::default()
        };
        assert_eq!(
            compiler_options_affect_emit(Some(&a), Some(&b)),
            want,
            "emit comparison for paths {paths:?}"
        );
        assert_eq!(
            compiler_options_affect_semantic_diagnostics(Some(&a), Some(&b)),
            want,
            "diagnostics comparison for paths {paths:?}"
        );
        let clone = a.clone();
        assert!(
            !compiler_options_affect_emit(Some(&a), Some(&clone))
                && !compiler_options_affect_semantic_diagnostics(Some(&a), Some(&clone)),
            "Equal paths and base directories must not invalidate cached results"
        );
    }
}

// Go TestDisableDynamicImportExtensionRewritingInvalidation
#[test]
fn disable_dynamic_import_extension_rewriting_invalidation() {
    let before = CompilerOptions {
        disable_dynamic_import_extension_rewriting: Tristate::False,
        ..Default::default()
    };
    let after = CompilerOptions {
        disable_dynamic_import_extension_rewriting: Tristate::True,
        ..Default::default()
    };
    assert!(
        compiler_options_affect_semantic_diagnostics(Some(&before), Some(&after)),
        "Changing dynamic import extension rewriting must invalidate cached diagnostics"
    );
    assert!(
        !compiler_options_affect_semantic_diagnostics(Some(&after), Some(&after.clone())),
        "Unchanged dynamic import extension rewriting must not invalidate cached diagnostics"
    );
}

// Go TestCompilerOptionInvalidationStrictDefaults
#[test]
fn compiler_option_invalidation_strict_defaults() {
    let a = CompilerOptions::default();
    let mut b = CompilerOptions { strict: Tristate::True, ..Default::default() };
    assert!(
        !compiler_options_affect_emit(Some(&a), Some(&b))
            && !compiler_options_affect_semantic_diagnostics(Some(&a), Some(&b)),
        "Explicitly enabling the default strict mode must not invalidate cached results"
    );
    b.strict = Tristate::False;
    assert!(
        compiler_options_affect_emit(Some(&a), Some(&b))
            && compiler_options_affect_semantic_diagnostics(Some(&a), Some(&b)),
        "Disabling implied strict options must invalidate cached results"
    );
    let a = CompilerOptions {
        strict: Tristate::False,
        no_implicit_any: Tristate::False,
        no_implicit_this: Tristate::False,
        strict_bind_call_apply: Tristate::False,
        strict_builtin_iterator_return: Tristate::False,
        strict_function_types: Tristate::False,
        strict_null_checks: Tristate::True,
        strict_property_initialization: Tristate::False,
        use_unknown_in_catch_variables: Tristate::False,
        ..Default::default()
    };
    let mut b = a.clone();
    b.strict = Tristate::True;
    assert!(
        !compiler_options_affect_emit(Some(&a), Some(&b))
            && !compiler_options_affect_semantic_diagnostics(Some(&a), Some(&b)),
        "Changing strict must respect explicit overrides of its suboptions"
    );
}
