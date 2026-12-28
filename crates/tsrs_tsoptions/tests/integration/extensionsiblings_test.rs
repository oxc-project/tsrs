// Port of Go `tsoptions/extensionsiblings_test.go`.

use tsrs_core::collections::OrderedMap;
use tsrs_core::tspath;
use tsrs_core::{CompilerOptions, bool_to_tristate};
use tsrs_tsoptions::commandlineoption::CompilerOptionsValue;
use tsrs_tsoptions::tsconfigparsing::{
    get_supported_extensions, new_extension_siblings, parse_json_config_file_content,
};
use tsrs_tsoptions::tsoptionstest::new_vfs_parse_config_host;
use tsrs_vfs::FS;
use tsrs_vfs::vfsmatch::vfsmatch;

// extensionsiblings_test.go:17 TestExtensionSiblingKey
#[test]
fn extension_sibling_key() {
    let files = [
        "/p/a.ts",
        "/p/A.TS",
        "/p/Foo.d.ts",
        "/p/Foo.D.TS",
        "/p/x.d.mts",
        "/p/x.d.cts",
        "/p/x.d.json.ts",
        "/p/Comp.vue",
        "/p/Comp.d.vue.ts",
        "/p/noext",
        "/p/dir.v1/a.js",
        "/p/İstanbul.tsx",
        "c:/P/a.mjs",
        "//server/share/A.cjs",
        "file:///c:/P/a.ts",
        "^/untitled/ts-nul-authority/Untitled-1.ts",
        "^/~ts-uri~/custom/authority/A.ts",
    ];
    let mut exts: Vec<&str> = tspath::ALL_SUPPORTED_EXTENSIONS_WITH_JSON
        .iter()
        .flat_map(|group| group.iter().copied())
        .collect();
    exts.extend([".vue", ".d.vue.ts"]);
    for use_case_sensitive_file_names in [true, false] {
        let key_mapper =
            |f: &str| tspath::get_canonical_file_name(f, use_case_sensitive_file_names);
        for file in files {
            let key = key_mapper(file);
            let siblings = new_extension_siblings(file, &key, &key_mapper);
            for ext in &exts {
                assert_eq!(
                    siblings.sibling_key(ext),
                    key_mapper(&tspath::change_extension(file, ext)),
                    "caseSensitive={use_case_sensitive_file_names} {file} -> {ext}"
                );
            }
        }
    }

    let insensitive = |f: &str| tspath::get_canonical_file_name(f, false);
    for (file, derived) in [
        ("/p/A.ts", true),
        // canonical key's extension differs from the file's
        ("/p/A.TS", false),
        ("/p/noext", false),
        ("^/~ts-uri~/custom/authority/a.ts", false),
    ] {
        let key = insensitive(file);
        let siblings = new_extension_siblings(file, &key, &insensitive);
        assert_eq!(siblings.key_mapper.is_none(), derived, "{file}");
    }
}

fn string_array(values: &[&str]) -> CompilerOptionsValue {
    CompilerOptionsValue::StringArray(values.iter().map(ToString::to_string).collect())
}

// extensionsiblings_test.go:124 runGetFileNames. Go calls getFileNamesFromConfigSpecs; tsrs goes through
// parse_json_config_file_content with the same "files", "include" and allowJs, which calls it.
fn run_get_file_names(
    files: &[String],
    include: &[&str],
    literals: &[&str],
    allow_js: bool,
    insensitive: bool,
) -> (Vec<String>, Vec<String>) {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let use_case_sensitive_file_names = !insensitive;
    let mut contents: Vec<(String, &str)> = Vec::new();
    let mut seen = rustc_hash::FxHashSet::default();
    for f in files {
        let path = format!("/p/{f}");
        if seen.insert(tspath::get_canonical_file_name(&path, use_case_sensitive_file_names)) {
            contents.push((path, ""));
        }
    }
    let contents: Vec<(&str, &str)> = contents.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let host = new_vfs_parse_config_host(&contents, "/p", use_case_sensitive_file_names);

    let mut json = OrderedMap::default();
    if !literals.is_empty() {
        json.insert("files".to_string(), string_array(literals));
    }
    json.insert("include".to_string(), string_array(include));
    let mut compiler_options = OrderedMap::default();
    compiler_options.insert("allowJs".to_string(), CompilerOptionsValue::Bool(allow_js));
    json.insert("compilerOptions".to_string(), CompilerOptionsValue::Object(compiler_options));
    let parsed = parse_json_config_file_content(
        db,
        CompilerOptionsValue::Object(json),
        &host,
        "/p",
        None,
        "/p/tsconfig.json",
        &[],
        None,
    );
    let got = parsed.file_names().to_vec();

    let options = CompilerOptions { allow_js: bool_to_tristate(allow_js), ..Default::default() };
    let want = reference_get_file_names(host.vfs.as_ref(), literals, include, &options);
    (got, want)
}

// extensionsiblings_test.go:161 referenceGetFileNames
// referenceGetFileNames is getFileNamesFromConfigSpecs without JSON handling,
// computing sibling keys by changing the extension and remapping.
fn reference_get_file_names(
    host: &dyn FS,
    literals: &[&str],
    include: &[&str],
    options: &CompilerOptions,
) -> Vec<String> {
    let key_mapper =
        |f: &str| tspath::get_canonical_file_name(f, host.use_case_sensitive_file_names());
    let mut literal_file_map: OrderedMap<String, String> = OrderedMap::default();
    let mut wildcard_file_map: OrderedMap<String, String> = OrderedMap::default();
    let supported = get_supported_extensions(Some(options), &[]);
    for l in literals {
        let f = format!("/p/{l}");
        literal_file_map.insert(key_mapper(&f), f);
    }
    let matching_groups = |file: &str| -> Vec<String> {
        let mut group = Vec::new();
        for g in &supported {
            let g: Vec<&str> = g.iter().map(String::as_str).collect();
            if tspath::file_extension_is_one_of(file, &g) {
                group.extend(g.iter().map(ToString::to_string));
            }
        }
        group
    };
    let flat: Vec<String> = supported.iter().flatten().cloned().collect();
    for file in vfsmatch::read_directory(
        host,
        "/p",
        "/p",
        &flat,
        &[] as &[&str],
        include,
        vfsmatch::UNLIMITED_DEPTH,
    ) {
        let group = matching_groups(&file);
        let has_file = |wildcard_file_map: &OrderedMap<String, String>, f: &str| {
            let k = key_mapper(f);
            literal_file_map.contains_key(&k) || wildcard_file_map.contains_key(&k)
        };
        let mut higher = false;
        for ext in &group {
            if tspath::file_extension_is(&file, ext)
                && (ext != tspath::EXTENSION_TS
                    || !tspath::file_extension_is(&file, tspath::EXTENSION_DTS))
            {
                break;
            }
            if has_file(&wildcard_file_map, &tspath::change_extension(&file, ext)) {
                if ext == tspath::EXTENSION_DTS
                    && (tspath::file_extension_is(&file, tspath::EXTENSION_JS)
                        || tspath::file_extension_is(&file, tspath::EXTENSION_JSX))
                {
                    continue;
                }
                higher = true;
                break;
            }
        }
        if higher {
            continue;
        }
        for ext in group.iter().rev() {
            if tspath::file_extension_is(&file, ext) {
                break;
            }
            wildcard_file_map.shift_remove(&key_mapper(&tspath::change_extension(&file, ext)));
        }
        let key = key_mapper(&file);
        if !literal_file_map.contains_key(&key) && !wildcard_file_map.contains_key(&key) {
            wildcard_file_map.insert(key, file);
        }
    }
    literal_file_map.into_values().chain(wildcard_file_map.into_values()).collect()
}

struct Example {
    files: &'static [&'static str],
    include: &'static [&'static str],
    literals: &'static [&'static str],
    allow_js: bool,
    insens: bool,
    expected: &'static [&'static str],
}

// extensionsiblings_test.go:53 TestGetFileNamesExtensionPriority/examples
#[test]
fn get_file_names_extension_priority_examples() {
    let ex = |files, include, expected| Example {
        files,
        include,
        literals: &[],
        allow_js: false,
        insens: false,
        expected,
    };
    let cases = [
        ex(&["a.ts", "a.d.ts"], &["**/*"], &["/p/a.ts"]),
        ex(&["a.ts", "a.tsx"], &["**/*"], &["/p/a.ts"]),
        Example { allow_js: true, ..ex(&["a.ts", "a.js"], &["**/*"], &["/p/a.ts"]) },
        Example { allow_js: true, ..ex(&["a.js", "a.ts"], &["**/*.js", "**/*.ts"], &["/p/a.ts"]) },
        Example { allow_js: true, ..ex(&["a.d.ts", "a.js"], &["**/*"], &["/p/a.d.ts", "/p/a.js"]) },
        ex(
            &["a.mts", "a.d.mts", "a.cts", "a.d.cts"],
            &["**/*"],
            &["/p/a.cts", "/p/a.d.cts", "/p/a.mts"],
        ),
        Example { insens: true, ..ex(&["A.ts", "a.d.ts"], &["**/*"], &["/p/A.ts"]) },
        ex(&["A.ts", "a.d.ts"], &["**/*"], &["/p/A.ts", "/p/a.d.ts"]),
        Example {
            literals: &["a.d.ts"],
            ..ex(&["a.d.ts", "a.ts"], &["**/*"], &["/p/a.d.ts", "/p/a.ts"])
        },
        Example { literals: &["a.ts"], ..ex(&["a.ts", "a.d.ts"], &["**/*"], &["/p/a.ts"]) },
    ];
    for c in &cases {
        let files: Vec<String> = c.files.iter().map(ToString::to_string).collect();
        let (mut got, mut want) =
            run_get_file_names(&files, c.include, c.literals, c.allow_js, c.insens);
        got.sort();
        want.sort();
        assert_eq!(got, c.expected, "{:?} {:?}", c.files, c.include);
        assert_eq!(want, c.expected, "{:?} {:?}", c.files, c.include);
    }
}

// extensionsiblings_test.go:88 TestGetFileNamesExtensionPriority/differential. Go also passes the content-mapper
// extension `.vue` in half the runs; tsrs leaves it out, because with a content mapper tsrs also drops a mapped file's
// `.d<ext>.ts` declaration output, which Go's reference does not (a tsrs-only rule, see
// `mapped_source_of_declaration_output`). Go draws from math/rand's PCG(1, 2); this uses a fixed xorshift sequence.
#[test]
fn get_file_names_extension_priority_differential() {
    let stems = ["a", "A", "sub/a", "b.d", "İ"];
    let exts = [
        ".ts",
        ".tsx",
        ".d.ts",
        ".js",
        ".jsx",
        ".mts",
        ".d.mts",
        ".cts",
        ".d.cts",
        ".mjs",
        ".cjs",
        ".vue",
        ".d.vue.ts",
        ".TS",
        ".D.TS",
    ];
    let includes: [&[&str]; 5] = [
        &["**/*"],
        &["**/*.js", "**/*.ts"],
        &["**/*.d.ts", "**/*.ts", "**/*.tsx"],
        &["**/*.vue", "**/*"],
        &["**/*.mjs", "**/*.mts", "**/*.d.mts"],
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut int_n = |n: usize| -> usize {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % n as u64).unwrap()
    };
    for i in 0..3000 {
        let mut files: Vec<String> = Vec::new();
        for stem in stems {
            for ext in exts {
                if int_n(4) == 0 {
                    files.push(format!("{stem}{ext}"));
                }
            }
        }
        let literal;
        let mut literals: &[&str] = &[];
        if !files.is_empty() && int_n(3) == 0 {
            literal = [files[int_n(files.len())].as_str()];
            literals = &literal;
        }
        let (got, want) = run_get_file_names(
            &files,
            includes[i % includes.len()],
            literals,
            i % 3 != 0,
            i % 4 < 2,
        );
        assert_eq!(got, want, "{files:?} {literals:?} {i}");
    }
}
