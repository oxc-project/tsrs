// internal/testutil/harnessutil/checkorderfuzz_ls.go

use std::sync::{Arc, LazyLock};

use rustc_hash::FxHashMap;
use tsrs_ast::{self as ast, Node, SourceFile};
use tsrs_compiler::{self as compiler, Program};
use tsrs_core::{P, TextPos, Tristate};
use tsrs_ls::autoimport::{ProjectID, Registry};
use tsrs_ls::lsconv::{self, Converters};
use tsrs_ls::lsutil::{
    IncludeInlayParameterNameHints, InlayHintsPreferences, UserPreferences,
    new_default_user_preferences,
};
use tsrs_ls::sourcemap::ECMALineInfo;
use tsrs_ls::{Host, LanguageService, WorkspaceFolder, new_language_service};
use tsrs_lsproto::{self as lsproto, json::Json};
use tsrs_scanner as scanner;

use crate::checkorderfuzz::FuzzQueryKind;

// Setting TS_CHECK_ORDER_FUZZ_LS=1 as well also makes language service
// requests queries: hover, definition, type definition and highlights at
// identifiers, implementation and references at declaration names, signature
// help at arguments, member completions after property accesses, and the
// inlay hints of a file. Their results must not differ either.
pub(crate) static FUZZ_LS: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("TS_CHECK_ORDER_FUZZ_LS").is_some_and(|v| !v.is_empty()));

// fuzzLSNodeQueryKinds returns the kinds of language service request that
// apply to node.
pub(crate) fn fuzz_ls_node_query_kinds<'db>(
    node: P<'db, Node<'db>>,
    mut kinds: Vec<FuzzQueryKind>,
) -> Vec<FuzzQueryKind> {
    if !*FUZZ_LS || ast::position_is_synthesized(node.pos()) {
        return kinds;
    }
    if ast::is_identifier(node) {
        kinds.extend([
            FuzzQueryKind::Hover,
            FuzzQueryKind::Definition,
            FuzzQueryKind::TypeDefinition,
            FuzzQueryKind::Highlights,
        ]);
        if ast::is_declaration_name(node) {
            // These search the whole program, so only declarations are
            // asked, each of which their uses lead to.
            kinds.extend([FuzzQueryKind::Implementation, FuzzQueryKind::References]);
        }
        let parent = node.parent().unwrap();
        if ast::is_property_access_expression(parent) && parent.name() == Some(node) {
            kinds.push(FuzzQueryKind::Completion);
        }
    }
    if let Some(parent) = node.parent()
        && ast::is_call_or_new_expression(parent)
        && Some(node) != parent.expression()
    {
        kinds.push(FuzzQueryKind::SignatureHelp);
    }
    kinds
}

pub(crate) fn fuzz_is_ls_query(kind: FuzzQueryKind) -> bool {
    kind >= FuzzQueryKind::Hover
}

// fuzzLanguageService returns a language service for program.
pub(crate) fn fuzz_language_service<'db>(program: &Program<'db>) -> FuzzLSService<'db> {
    // Results in lib files are converted often, and computing their line
    // maps each time makes requests quadratic in their size.
    let cwd = program.get_current_directory().to_owned();
    let sensitive = program.use_case_sensitive_file_names();
    let maps = program
        .get_source_files()
        .iter()
        .map(|f| {
            (
                tsrs_core::tspath::to_path(f.file_name(), &cwd, sensitive),
                lsconv::compute_lsp_line_starts(f.text()),
            )
        })
        .collect::<FxHashMap<_, _>>();
    let converters = lsconv::new_converters(lsproto::PositionEncodingKind::UTF16, move |name| {
        maps.get(&tsrs_core::tspath::to_path(name, &cwd, sensitive)).cloned()
    });
    let host =
        Arc::new(FuzzLSHost { program: program.to_arc(), converters: Arc::clone(&converters) });
    FuzzLSService {
        ls: new_language_service(ProjectID("fuzz".to_string()), program, host, ""),
        converters,
    }
}

pub(crate) struct FuzzLSService<'db> {
    ls: LanguageService<'db>,
    converters: Arc<Converters>,
}

// fuzzLSResult makes the language service request of kind at node, or for
// the whole file if node is None, returning its result as text.
pub(crate) fn fuzz_ls_result<'db>(
    ctx: &compiler::Context,
    lang: &FuzzLSService<'db>,
    file: P<'db, SourceFile<'db>>,
    node: Option<P<'db, Node<'db>>>,
    kind: FuzzQueryKind,
) -> String {
    let uri = lsconv::file_name_to_document_uri(file.file_name());
    if uri.file_name() != file.file_name() {
        // The language service cannot find a file whose name a URI does not
        // preserve.
        return String::new();
    }
    let position = |pos: u32| lang.converters.to_lsp_position(&file, TextPos::source(pos)).0;
    let token_position = || position(scanner::get_token_pos_of_node(node.unwrap(), file, false));
    let text_document = || lsproto::TextDocumentIdentifier { uri: uri.clone() };
    match kind {
        FuzzQueryKind::Hover => json_text(lang.ls.provide_hover(
            file.db,
            ctx,
            &lsproto::HoverParams {
                text_document: text_document(),
                position: token_position(),
                work_done_token: None,
                verbosity_level: None,
            },
        )),
        FuzzQueryKind::Definition => {
            json_text(lang.ls.provide_definition(ctx, &uri, token_position()))
        }
        FuzzQueryKind::SignatureHelp => {
            json_text(lang.ls.provide_signature_help(ctx, &uri, token_position(), None))
        }
        FuzzQueryKind::Completion => {
            let end = node.unwrap().end().expect_source("queried nodes have source positions");
            json_text(lang.ls.provide_completion(ctx, &uri, position(end), None).map(
                |mut completions| {
                    if let Some(list) = &mut completions.list {
                        // Editors sort items by sort text and label, and the language
                        // service leaves those that tie in no particular order.
                        list.items.sort_by(|a, b| {
                            fuzz_sort_text(a)
                                .cmp(fuzz_sort_text(b))
                                .then_with(|| a.label.cmp(&b.label))
                        });
                    }
                    completions
                },
            ))
        }
        FuzzQueryKind::TypeDefinition | FuzzQueryKind::Implementation => {
            let locations = if kind == FuzzQueryKind::TypeDefinition {
                lang.ls.provide_type_definition(ctx, &uri, token_position())
            } else {
                lang.ls.provide_implementations(
                    file.db,
                    ctx,
                    &lsproto::ImplementationParams {
                        text_document: text_document(),
                        position: token_position(),
                        work_done_token: None,
                        partial_result_token: None,
                    },
                    None, // orchestrator
                )
            };
            json_text(locations.map(|mut locations| {
                if let Some(locations) = &mut locations.locations {
                    fuzz_sort_by_json(locations);
                }
                if let Some(links) = &mut locations.definition_links {
                    fuzz_sort_by_json(links);
                }
                locations
            }))
        }
        FuzzQueryKind::References => json_text(
            lang.ls
                .provide_references(
                    file.db,
                    ctx,
                    &lsproto::ReferenceParams {
                        text_document: text_document(),
                        position: token_position(),
                        work_done_token: None,
                        partial_result_token: None,
                        context: lsproto::ReferenceContext { include_declaration: true },
                    },
                    None, // orchestrator
                )
                .map(|mut references| {
                    if let Some(locations) = &mut references.locations {
                        fuzz_sort_by_json(locations);
                    }
                    references
                }),
        ),
        FuzzQueryKind::Highlights => {
            json_text(lang.ls.provide_document_highlights(ctx, &uri, token_position()).map(
                |mut highlights| {
                    if let Some(document_highlights) = &mut highlights.document_highlights {
                        fuzz_sort_by_json(document_highlights);
                    }
                    highlights
                },
            ))
        }
        FuzzQueryKind::InlayHints => {
            let mut params = lsproto::InlayHintParams::default();
            params.text_document = text_document();
            params.range =
                lsproto::Range { start: position(0), end: position(file.text().len() as u32) };
            json_text(lang.ls.provide_inlay_hint(ctx, &params))
        }
        // Go's switch leaves the result nil, which marshals to "null".
        _ => String::new(),
    }
}

// The rest of fuzzLSResult: the result as JSON text, "" for null.
fn json_text<T: Json>(result: Result<T, lsproto::Error>) -> String {
    let result = match result {
        Ok(result) => result,
        Err(err) => return format!("error: {err}"),
    };
    match lsproto::json::marshal(&result) {
        Ok(text) if text == "null" => String::new(),
        Ok(text) => text,
        Err(err) => format!("error: {err}"),
    }
}

// fuzzSortByJSON sorts locations, which requests find in no particular
// order.
fn fuzz_sort_by_json<T: Json>(items: &mut [T]) {
    let key = |item: &T| lsproto::json::marshal(item).unwrap_or_default();
    items.sort_by_cached_key(key);
}

fn fuzz_sort_text(item: &lsproto::CompletionItem) -> &str {
    item.sort_text.as_deref().unwrap_or("")
}

// fuzzLSHost is the language service host of a program alone.
struct FuzzLSHost<'db> {
    program: Arc<Program<'db>>,
    converters: Arc<Converters>,
}

impl Host for FuzzLSHost<'_> {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.program.host().fs().use_case_sensitive_file_names()
    }

    fn read_file(&self, path: &str) -> Option<String> {
        self.program.host().fs().read_file(path)
    }

    fn converters(&self) -> Arc<Converters> {
        Arc::clone(&self.converters)
    }

    fn get_preferences(&self, _active_file: &str) -> UserPreferences {
        let mut preferences = new_default_user_preferences();
        preferences.include_completions_for_module_exports = Tristate::False;
        preferences.include_completions_for_import_statements = Tristate::False;
        preferences.inlay_hints = InlayHintsPreferences {
            include_inlay_enum_member_value_hints: Tristate::True,
            include_inlay_function_like_return_type_hints: Tristate::True,
            include_inlay_function_parameter_type_hints: Tristate::True,
            include_inlay_parameter_name_hints: IncludeInlayParameterNameHints::All,
            include_inlay_property_declaration_type_hints: Tristate::True,
            include_inlay_variable_type_hints: Tristate::True,
            ..InlayHintsPreferences::default()
        };
        preferences
    }

    fn get_workspace_folders(&self) -> &[WorkspaceFolder] {
        &[]
    }

    fn get_ecma_line_info(&self, file_name: &str) -> Option<Arc<ECMALineInfo>> {
        let file = self.program.get_source_file(file_name)?;
        Some(tsrs_ls::sourcemap::create_ecma_line_info(
            file.text().to_string(),
            file.ecma_line_map().to_vec(),
        ))
    }

    fn auto_import_registry(&self) -> Option<Arc<Registry>> {
        None
    }

    fn read_directory(
        &self,
        _current_dir: &str,
        _path: &str,
        _extensions: &[String],
        _excludes: &[String],
        _includes: &[String],
        _depth: usize,
    ) -> Vec<String> {
        Vec::new()
    }

    fn get_directories(&self, _path: &str) -> Vec<String> {
        Vec::new()
    }

    fn directory_exists(&self, path: &str) -> bool {
        self.program.host().fs().directory_exists(path)
    }

    fn file_exists(&self, path: &str) -> bool {
        self.program.host().fs().file_exists(path)
    }
}
