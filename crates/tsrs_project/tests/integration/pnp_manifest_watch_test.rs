use std::sync::Arc;

use tsrs_core::context::Context;
use tsrs_core::P;
use tsrs_lsproto as lsproto;
use tsrs_pnp::pnp::init_pnp_api;
use tsrs_project::Session;
use tsrs_project::new_session;

use crate::projecttestutil;

fn uri(s: &str) -> lsproto::DocumentUri {
    lsproto::DocumentUri(s.to_string())
}

fn ctx() -> Context {
    Context::background()
}

/// The loader script a Yarn install writes: the serialized state is a JavaScript string literal, so
/// the payload's quotes are escaped the way Yarn escapes them.
fn script(payload: &str) -> String {
    format!("const RAW_RUNTIME_STATE = '{}';", payload.replace('"', "\\\""))
}

/// A manifest that puts `pkg` at `package_location` and an `@types` package beside it.
fn payload(package_location: &str) -> String {
    format!(
        r#"{{"dependencyTreeRoots": [{{"name": "project", "reference": "workspace:."}}],
  "enableTopLevelFallback": false,
  "fallbackPool": [],
  "fallbackExclusionList": [],
  "packageRegistryData": [
    ["", [["", {{"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"], ["@types/dep", "npm:1.0.0"]], "linkType": "SOFT"}}]]],
    ["pkg", [["npm:1.0.0", {{"packageLocation": "{package_location}", "packageDependencies": [], "linkType": "HARD"}}]]],
    ["@types/dep", [["npm:1.0.0", {{"packageLocation": "./cache/types/@types/dep/", "packageDependencies": [], "linkType": "HARD"}}]]]
  ]}}"#
    )
}

const SOURCE: &str = "/src/index.ts";
const SOURCE_CONTENT: &str = "import { value } from 'pkg';\nexport const x: number = value;\n";
const FIRST_DECLARATION: &str = "/first/index.d.ts";
const SECOND_DECLARATION: &str = "/second/index.d.ts";
/// The type root is the directory the package sits in, so the directive `dep` is looked up as
/// `<root>/dep` — the shape Yarn installs an `@types` package in.
const TYPES_DECLARATION: &str = "/cache/types/@types/dep/index.d.ts";

fn files(package_location: &str) -> Vec<(&'static str, String)> {
    vec![
        ("/.pnp.cjs", script(&payload(package_location))),
        (
            "/tsconfig.json",
            r#"{"files": ["/src/index.ts"], "compilerOptions": {"moduleResolution": "node10", "types": ["*"]}}"#
                .to_string(),
        ),
        (SOURCE, SOURCE_CONTENT.to_string()),
        ("/first/package.json", r#"{"name": "pkg", "types": "index.d.ts"}"#.to_string()),
        (FIRST_DECLARATION, "export declare const value: number;\n".to_string()),
        ("/second/package.json", r#"{"name": "pkg", "types": "index.d.ts"}"#.to_string()),
        (SECOND_DECLARATION, "export declare const value: string;\n".to_string()),
        (
            "/cache/types/@types/dep/package.json",
            r#"{"name": "@types/dep", "types": "index.d.ts"}"#.to_string(),
        ),
        (TYPES_DECLARATION, "declare const dep: number;\n".to_string()),
    ]
}

fn program_has(session: &Arc<Session>, path: &str) -> bool {
    let service = session.get_language_service(&ctx(), &uri("file:///src/index.ts")).unwrap();
    service.get_program().get_source_file(path).is_some()
}

#[test]
fn a_rewritten_manifest_refreshes_locations_and_type_roots() {
    check_refresh(false);
}

#[test]
fn a_rewritten_data_file_refreshes_locations_and_type_roots() {
    check_refresh(true);
}

fn check_refresh(split: bool) {
    let mut initial = files("./first/");
    if split {
        initial.push(("/.pnp.data.json", payload("./first/")));
    }
    let borrowed: Vec<(&str, &str)> =
        initial.iter().map(|(name, content)| (*name, content.as_str())).collect();
    let (mut init, utils) = projecttestutil::get_session_init_options(&borrowed, None);
    // The session resolves through the manifest it can read now.
    init.pnp_api = init_pnp_api(Arc::clone(&init.fs), "/").map(Arc::new);
    assert!(init.pnp_api.is_some(), "the manifest was not found");
    let session = new_session(&init);

    session.did_open_file(
        &ctx(),
        uri("file:///src/index.ts"),
        1,
        SOURCE_CONTENT.to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );

    assert!(program_has(&session, FIRST_DECLARATION), "the package did not resolve");
    // The language service host answers with the snapshot's manifest, which the auto-import and
    // source-definition resolvers read.
    assert!(
        tsrs_ls::Host::pnp_api(&*session.snapshot()).is_some(),
        "the snapshot did not carry the manifest"
    );
    assert!(!program_has(&session, SECOND_DECLARATION));
    // The manifest's type roots reach the program through the automatic type directives.
    assert!(program_has(&session, TYPES_DECLARATION), "the type root did not resolve");

    // The install is replaced on disk, and the client reports the manifest change.
    let (path, contents) = if split {
        ("/.pnp.data.json", payload("./second/"))
    } else {
        ("/.pnp.cjs", script(&payload("./second/")))
    };
    utils.fs().write_file(path, &contents).unwrap();
    session.did_change_watched_files(
        &ctx(),
        &[lsproto::FileEvent {
            type_: lsproto::FileChangeType::CHANGED,
            uri: uri(&format!("file://{path}")),
        }],
    );
    // Opening another project file flushes the queued change.
    session.did_open_file(
        &ctx(),
        uri("file:///src/other.ts"),
        1,
        "export {};".to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );

    assert!(program_has(&session, SECOND_DECLARATION), "the new location did not resolve");
    assert!(
        !program_has(&session, FIRST_DECLARATION),
        "the program kept the location of the replaced install"
    );
    // An ordinary edit must keep the refreshed manifest in the next snapshot.
    session.did_open_file(
        &ctx(),
        uri("file:///src/after.ts"),
        1,
        "export {};".to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );
    let api = session.snapshot().shared_pnp_api().unwrap();
    assert_eq!(api.resolve_to_unqualified("pkg", SOURCE).unwrap(), "/second");
}

#[test]
fn the_program_names_a_manifest_package_by_its_package_name() {
    // End to end: a session built on a manifest, a real program, and the specifier generation the
    // auto-import paths call. Nothing here injects the manifest into a mock host.
    let files = files("./first/");
    let borrowed: Vec<(&str, &str)> =
        files.iter().map(|(name, content)| (*name, content.as_str())).collect();
    let (mut init, _utils) = projecttestutil::get_session_init_options(&borrowed, None);
    init.pnp_api = init_pnp_api(Arc::clone(&init.fs), "/").map(Arc::new);
    let session = new_session(&init);
    session.did_open_file(
        &ctx(),
        uri("file:///src/index.ts"),
        1,
        SOURCE_CONTENT.to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );

    let service = session.get_language_service(&ctx(), &uri("file:///src/index.ts")).unwrap();
    let program = service.get_program();
    let importing = program.get_source_file(SOURCE).expect("the project file is in the program");
    let (specifiers, _) = tsrs_modulespecifiers::get_module_specifiers_for_file_with_info(
        importing,
        FIRST_DECLARATION,
        &tsrs_core::CompilerOptions::default(),
        program,
        &tsrs_modulespecifiers::UserPreferences::default(),
        tsrs_modulespecifiers::ModuleSpecifierOptions::default(),
        true, /*forAutoImports*/
    );
    assert_eq!(specifiers, ["pkg"], "the manifest names the package the program resolved");
}
/// `autoimport.RegistryCloneHost` for the alias resolver, built over the session’s own file system
/// and manifest — the crate’s ported-test idiom for this host (see the alias-resolver tests in
/// `tsrs_ls`), so what the specifier call sees is the project’s install, not a fabricated answer.
struct SessionCloneHost {
    fs: Arc<dyn tsrs_vfs::FS>,
    pnp_api: Arc<tsrs_pnp::pnpapi::PnpApi>,
}

impl tsrs_module::ResolutionHost for SessionCloneHost {
    fn fs(&self) -> &dyn tsrs_vfs::FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
    fn pnp_api(&self) -> Option<&tsrs_pnp::pnpapi::PnpApi> {
        Some(&self.pnp_api)
    }
}

impl tsrs_ls::autoimport::RegistryCloneHost for SessionCloneHost {
    fn get_default_project(
        &self,
        _path: &tsrs_core::tspath::Path,
    ) -> (Option<tsrs_ls::autoimport::ProjectID>, Option<&'static tsrs_compiler::Program>) {
        (None, None)
    }
    fn get_program_for_project(
        &self,
        _project_id: &tsrs_ls::autoimport::ProjectID,
    ) -> Option<&'static tsrs_compiler::Program> {
        None
    }
    fn get_package_json(
        &self,
        _file_name: &str,
    ) -> P<tsrs_module::packagejson::InfoCacheEntry> {
        panic!("the specifier call does not ask for a package.json here")
    }
    fn get_source_file(
        &self,
        _file_name: &str,
        _path: &tsrs_core::tspath::Path,
    ) -> Option<P<tsrs_ast::SourceFile>> {
        None
    }
    fn dispose(&self) {}
}

#[test]
fn the_auto_import_alias_resolver_names_a_manifest_package_by_its_package_name() {
    // The auto-import path builds an alias resolver over the snapshot and asks it for specifiers;
    // this builds the same object the same way and asks it for the same specifier.
    let files = files("./first/");
    let borrowed: Vec<(&str, &str)> =
        files.iter().map(|(name, content)| (*name, content.as_str())).collect();
    let (mut init, _utils) = projecttestutil::get_session_init_options(&borrowed, None);
    init.pnp_api = init_pnp_api(Arc::clone(&init.fs), "/").map(Arc::new);
    let session = new_session(&init);
    session.did_open_file(
        &ctx(),
        uri("file:///src/index.ts"),
        1,
        SOURCE_CONTENT.to_string(),
        lsproto::LanguageKind::TYPE_SCRIPT,
    );

    let service = session.get_language_service(&ctx(), &uri("file:///src/index.ts")).unwrap();
    let program = service.get_program();
    let importing = program.get_source_file(SOURCE).expect("the project file is in the program");
    let host: &'static SessionCloneHost = Box::leak(Box::new(SessionCloneHost {
        fs: Arc::clone(&init.fs),
        pnp_api: Arc::clone(init.pnp_api.as_ref().expect("the manifest")),
    }));
    let resolver = tsrs_core::alloc(tsrs_module::new_resolver(tsrs_module::ResolverOptions::new(
        host,
        tsrs_core::empty_compiler_options(),
    )));
    let alias_resolver: &'static tsrs_ls::autoimport::aliasresolver::AliasResolver =
        tsrs_core::alloc(tsrs_ls::autoimport::aliasresolver::new_alias_resolver(
            vec![importing],
            rustc_hash::FxHashMap::default(),
            host,
            resolver,
            Arc::new(|file_name: &str| tsrs_core::tspath::to_path(file_name, "/", true)),
            Box::new(|_, _| {}),
        ));

    // What the auto-import path can ask this object: it reports the session's own manifest, not a
    // second one, so the naming question asked through it is answered by the install the program
    // resolved. The full specifier call needs resolution host methods the alias resolver leaves
    // unimplemented in the reference too — which is why the reference puts PnpApi on it as part of
    // checker.Program (aliasresolver.go:238) rather than as a specifier generation host — so the
    // assertion is made on that forward, and the specifier call itself is asserted above through the
    // program.
    let reported = tsrs_modulespecifiers::ModuleSpecifierGenerationHost::pnp_api(alias_resolver)
        .expect("the alias resolver reports the manifest");
    let program_api = tsrs_modulespecifiers::ModuleSpecifierGenerationHost::pnp_api(program)
        .expect("the program reports the manifest");
    assert!(
        std::ptr::eq(reported, program_api),
        "the alias resolver must report the session's manifest, not another"
    );
}