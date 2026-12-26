use std::io::{Cursor, Write};

use tsrs_core::{CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptTarget};
use tsrs_module::resolver::{ResolverOptions, new_resolver};
use tsrs_module::types::ResolutionHost;
use tsrs_pnp::pnpapi::PnpApi;
use tsrs_vfs::pnpvfs::PnpVfs;
use tsrs_vfs::{FS, vfstest};

/// A project installed with Yarn Plug'n'Play: the only copy of \`pkg\` is inside the archive the
/// manifest points at, and one directory is left out of `PnP`'s management.
const MANIFEST: &str = r#"{
    "dependencyTreeRoots": [{"name": "project", "reference": "workspace:."}],
    "ignorePatternData": "^ignored(?:/(?!\\.{1,2}(?:/|$)).*|$)$",
    "enableTopLevelFallback": false,
    "fallbackPool": [],
    "fallbackExclusionList": [],
    "packageRegistryData": [
        ["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]],
        ["pkg", [["npm:1.0.0", {"packageLocation": "./.yarn/cache/pkg.zip/node_modules/pkg/", "packageDependencies": [], "linkType": "HARD"}]]]
    ]
}"#;

const PKG_DECLARATION: &str = "/project/.yarn/cache/pkg.zip/node_modules/pkg/index.d.ts";

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, contents) in entries {
        writer.start_file(*path, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

struct PnpHost {
    fs: Box<dyn FS>,
    cwd: String,
    pnp_api: PnpApi,
}

impl ResolutionHost for PnpHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
    fn pnp_api(&self) -> Option<&PnpApi> {
        Some(&self.pnp_api)
    }
}

struct PlainHost {
    fs: Box<dyn FS>,
    cwd: String,
}

impl ResolutionHost for PlainHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
}

fn node10_options() -> P<CompilerOptions> {
    P::new(CompilerOptions {
        module_resolution: ModuleResolutionKind::NODE10,
        module: ModuleKind::COMMON_JS,
        target: ScriptTarget::ES_NEXT,
        ..Default::default()
    })
}

fn resolve(host: &dyn ResolutionHost, containing_file: &str, specifier: &str) -> String {
    let resolver = new_resolver(ResolverOptions::new(host, node10_options()));
    let (resolved, _) =
        resolver.resolve_module_name(specifier, containing_file, ModuleKind::NONE, None).unwrap();
    resolved.resolved_file_name.to_string()
}

fn pnp_host(files: &[(&str, Vec<u8>)]) -> Box<PnpHost> {
    let fs = vfstest::from_map(files.to_vec(), true);
    let manifest =
        tsrs_pnp::manifestparser::parse_manifest_from_data(MANIFEST, "/project").unwrap();
    Box::new(PnpHost {
        fs: Box::new(PnpVfs::new(fs)),
        cwd: "/project".to_string(),
        pnp_api: PnpApi::from_manifest(
            manifest,
            std::sync::Arc::new(vfstest::from_map::<&str, &str>([], true)),
            "/project/.pnp.cjs",
        ),
    })
}

fn plug_and_play_project() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("/project/src/index.ts", b"import { value } from 'pkg';".to_vec()),
        ("/project/ignored/file.ts", b"export {};".to_vec()),
        (
            "/project/.yarn/cache/pkg.zip",
            archive(&[
                (
                    "node_modules/pkg/package.json",
                    br#"{"name":"pkg","version":"1.0.0","types":"index.d.ts"}"#,
                ),
                ("node_modules/pkg/index.d.ts", b"export declare const value: number;"),
            ]),
        ),
    ]
}

#[test]
fn resolves_a_package_through_the_pnp_manifest_into_its_zip() {
    let host = pnp_host(&plug_and_play_project());

    assert_eq!(resolve(&*host, "/project/src/index.ts", "pkg"), PKG_DECLARATION);
}

#[test]
fn resolves_the_directory_of_an_archived_package_without_selecting_its_entrypoint() {
    let host = pnp_host(&plug_and_play_project());
    let resolver = new_resolver(ResolverOptions::new(&*host, node10_options()));
    let directory = resolver
        .resolve_package_directory("pkg", "/project/src/index.ts", ModuleKind::NONE, None)
        .unwrap();
    assert_eq!(directory.resolved_file_name, "/project/.yarn/cache/pkg.zip/node_modules/pkg");
}

#[test]
fn leaves_ignored_directories_to_the_node_modules_algorithm() {
    let mut files = plug_and_play_project();
    let local = "/project/ignored/node_modules/local/index.d.ts";
    let sibling = "/sibling/node_modules/local/index.d.ts";
    for declaration in [local, sibling] {
        files.push((declaration, b"export declare const value: string;".to_vec()));
    }
    let host = pnp_host(&files);

    assert_eq!(resolve(&*host, "/project/ignored/file.ts", "local"), local);
    assert_eq!(resolve(&*host, "/sibling/file.ts", "local"), sibling);
    assert_eq!(resolve(&*host, "/project/ignored/file.ts", "pkg"), "");
    assert_eq!(resolve(&*host, "/project/src/index.ts", "not-declared"), "");
}

#[test]
fn resolves_node_modules_as_before_when_there_is_no_manifest() {
    let fs = vfstest::from_map(
        [
            ("/project/src/index.ts", "import { value } from 'pkg';"),
            (
                "/project/node_modules/pkg/package.json",
                r#"{"name":"pkg","version":"1.0.0","types":"index.d.ts"}"#,
            ),
            ("/project/node_modules/pkg/index.d.ts", "export declare const value: number;"),
        ],
        true,
    );
    let host = PlainHost { fs: Box::new(fs), cwd: "/project".to_string() };

    assert_eq!(
        resolve(&host, "/project/src/index.ts", "pkg"),
        "/project/node_modules/pkg/index.d.ts"
    );
}
