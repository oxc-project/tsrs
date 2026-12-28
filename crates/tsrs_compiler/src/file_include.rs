use std::fmt::Display;

use tsrs_ast::{
    self as ast, Diagnostic, FileReference, Kind, Node, SourceFile, new_compiler_diagnostic,
    new_diagnostic,
};
use tsrs_core::tspath::{self, Path};
use tsrs_core::{P, PackedStr};
use tsrs_diagnostics::{self as diagnostics, Message};
use tsrs_module::PackageId;
use tsrs_tsoptions as tsoptions;

use crate::program::Program;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReferenceKind {
    Import,
    ReferenceFile,
    TypeReferenceDirective,
    LibReferenceDirective,
}

#[derive(Clone, Copy, Debug)]
pub enum FileIncludeKind<'db> {
    Referenced {
        kind: ReferenceKind,
        file: PackedStr<'db>,
        // Keep the presence bit beside the tags so the full index fits in one word.
        index: usize,
        has_index: bool,
        synthetic: SyntheticImportKind,
    },
    RootFile(usize),
    LibFile(Option<usize>),
    AutomaticTypeDirectiveFile(P<'db, AutomaticTypeDirectiveFileData<'db>>),
    ContentMapperSupplemental(P<'db, Path>),
}

// fileInclude.go:29
pub struct FileIncludeReason<'db> {
    pub(crate) kind: FileIncludeKind<'db>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<FileIncludeReason>() == 24);

impl<'db> FileIncludeReason<'db> {
    pub(crate) fn new(kind: FileIncludeKind<'db>) -> Self {
        Self { kind }
    }

    pub(crate) fn new_referenced(
        db: tsrs_ast::Db<'db>,
        kind: ReferenceKind,
        file: &'db str,
        index: Option<usize>,
        synthetic: SyntheticImportKind,
    ) -> P<'db, FileIncludeReason<'db>> {
        P::new(
            db,
            Self::new(FileIncludeKind::Referenced {
                kind,
                file: PackedStr::new(db, file),
                index: index.unwrap_or_default(),
                has_index: index.is_some(),
                synthetic,
            }),
        )
    }

    pub(crate) fn is_referenced_file(&self) -> bool {
        matches!(self.kind, FileIncludeKind::Referenced { .. })
    }

    pub(crate) fn is_root_file(&self) -> bool {
        matches!(self.kind, FileIncludeKind::RootFile(_))
    }

    pub(crate) fn as_referenced_file_data(&self) -> ReferencedFileData<'db> {
        let FileIncludeKind::Referenced { kind, file, index, has_index, synthetic } = self.kind
        else {
            panic!("expected a referenced file");
        };
        ReferencedFileData {
            kind,
            file: file.as_str(),
            index: has_index.then_some(index),
            synthetic,
        }
    }
}

pub struct ReferencedFileData<'db> {
    pub(crate) kind: ReferenceKind,
    file: &'db str,
    index: Option<usize>,
    synthetic: SyntheticImportKind,
}

// fileInclude.go syntheticImportKind
// syntheticImportKind identifies a synthetic import by kind rather than by node, so that include reasons stay
// valid in programs that reuse them with a replaced file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyntheticImportKind {
    None,
    Helpers,
    JSXRuntime,
}

pub struct ReferenceFileLocation<'db> {
    file: P<'db, SourceFile<'db>>,
    node: Option<P<'db, Node<'db>>>,
    pub(crate) ref_: Option<P<'db, FileReference>>,
    package_id: PackageId<'db>,
    pub(crate) is_synthetic: bool,
}

impl<'db> ReferenceFileLocation<'db> {
    fn text(&self) -> String {
        if let Some(node) = self.node {
            if ast::node_is_synthesized(node) {
                format!("\"{}\"", node.text())
            } else {
                let text = self.file.text();
                let start = tsrs_scanner::skip_trivia(
                    text,
                    node.pos().expect_source("parsed nodes have source positions"),
                ) as usize;
                let end = node.end().expect_source("parsed nodes have source positions") as usize;
                tsrs_core::stringutil::slice_go_text(text, start, end).into_owned()
            }
        } else {
            let r = self.ref_.unwrap();
            self.file.text()[r
                .text_range
                .pos()
                .expect_source("file references have source positions")
                as usize
                ..r.text_range.end().expect_source("file references have source positions")
                    as usize]
                .to_string()
        }
    }

    pub(crate) fn diagnostic_at(
        &self,
        db: tsrs_ast::Db<'db>,
        message: &'static Message,
        args: &[&dyn Display],
    ) -> P<'db, Diagnostic<'db>> {
        if let Some(node) = self.node {
            tsoptions::create_diagnostic_for_node_in_source_file(self.file, node, message, args)
        } else {
            new_diagnostic(db, Some(self.file), self.ref_.unwrap().text_range, message, args)
        }
    }
}

pub struct AutomaticTypeDirectiveFileData<'db> {
    pub(crate) type_reference: &'db str,
    pub(crate) package_id: PackageId<'db>,
}

pub fn is_referenced_file<'db>(r: Option<P<'db, FileIncludeReason<'db>>>) -> bool {
    r.is_some_and(|r| r.is_referenced_file())
}

pub fn get_referenced_location<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
) -> ReferenceFileLocation<'db> {
    let ref_ = r.as_referenced_file_data();
    let file = program.get_source_file_by_path_str(ref_.file).unwrap();
    match ref_.kind {
        ReferenceKind::Import => {
            let mut specifier: Option<P<'db, Node<'db>>> = None;
            let is_synthetic = ref_.synthetic != SyntheticImportKind::None;
            let imports = file.imports();
            if ref_.synthetic == SyntheticImportKind::Helpers {
                specifier = Some(
                    program.synthetic_import(program.import_helpers_import_specifiers[ref_.file]),
                );
            } else if ref_.synthetic == SyntheticImportKind::JSXRuntime {
                specifier =
                    Some(program.synthetic_import(
                        program.jsx_runtime_import_specifiers[ref_.file].specifier,
                    ));
            } else if ref_.index.is_some_and(|index| index < imports.len()) {
                specifier = Some(imports[ref_.index.unwrap()]);
            } else {
                let mut aug_index = imports.len();
                for &imp in file.module_augmentations.get() {
                    if imp.kind() == Kind::StringLiteral {
                        if Some(aug_index) == ref_.index {
                            specifier = Some(imp);
                            break;
                        }
                        aug_index += 1;
                    }
                }
            }
            let specifier = specifier.unwrap();
            let package_id = program
                .get_resolved_module_from_module_specifier(file, specifier)
                .map_or_default(|r| r.package_id);
            ReferenceFileLocation {
                file,
                node: Some(specifier),
                ref_: None,
                package_id,
                is_synthetic,
            }
        }
        ReferenceKind::ReferenceFile => ReferenceFileLocation {
            file,
            node: None,
            ref_: Some(
                file.referenced_files()[ref_.index.expect("reference-file reasons have an index")],
            ),
            package_id: PackageId::default(),
            is_synthetic: false,
        },
        ReferenceKind::TypeReferenceDirective => ReferenceFileLocation {
            file,
            node: None,
            ref_: Some(
                file.type_reference_directives()
                    [ref_.index.expect("type-reference reasons have an index")],
            ),
            package_id: PackageId::default(),
            is_synthetic: false,
        },
        ReferenceKind::LibReferenceDirective => ReferenceFileLocation {
            file,
            node: None,
            ref_: Some(
                file.lib_reference_directives()
                    [ref_.index.expect("lib-reference reasons have an index")],
            ),
            package_id: PackageId::default(),
            is_synthetic: false,
        },
    }
}

pub fn to_diagnostic<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
    relative_file_name: bool,
) -> P<'db, Diagnostic<'db>> {
    let key = (r, relative_file_name);
    if let Some(diagnostic) = program.include_processor.reason_diagnostics.lock().unwrap().get(&key)
    {
        return *diagnostic;
    }
    // fileInclude.go:155: the absolute name when the relative path would start with a root.
    let diagnostic = compute_diagnostic(r, program, &|file_name: &str| {
        if relative_file_name
            && let Some(relative) = tspath::relative_path_from_path(
                program.get_current_directory(),
                file_name,
                program.use_case_sensitive_file_names(),
            )
        {
            return relative;
        }
        file_name.to_string()
    });
    *program.include_processor.reason_diagnostics.lock().unwrap().entry(key).or_insert(diagnostic)
}

fn compute_diagnostic<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
    to_file_name: &dyn Fn(&str) -> String,
) -> P<'db, Diagnostic<'db>> {
    match r.kind {
        FileIncludeKind::Referenced { .. } => {
            compute_reference_file_diagnostic(r, program, to_file_name)
        }
        FileIncludeKind::RootFile(index) => {
            if program.opts.config.config_file.is_some() {
                let config = program.opts.config;
                let file_name = tspath::get_normalized_absolute_path(
                    &config.file_names()[index],
                    program.get_current_directory(),
                );
                let matched_file_spec = config.get_matched_file_spec(&file_name);
                if !matched_file_spec.is_empty() {
                    return new_compiler_diagnostic(
                        program.db,
                        &diagnostics::PART_OF_FILES_LIST_IN_TSCONFIG_JSON,
                        &[&matched_file_spec, &to_file_name(&file_name)],
                    );
                }
                let (matched_include_spec, is_default_include_spec) =
                    config.get_matched_include_spec(&file_name);
                if matched_include_spec.is_empty() {
                    new_compiler_diagnostic(
                        program.db,
                        &diagnostics::ROOT_FILE_SPECIFIED_FOR_COMPILATION,
                        &[],
                    )
                } else if is_default_include_spec {
                    new_compiler_diagnostic(program.db, &diagnostics::MATCHED_BY_DEFAULT_INCLUDE_PATTERN_ASTERISK_ASTERISK_SLASH_ASTERISK, &[])
                } else {
                    new_compiler_diagnostic(
                        program.db,
                        &diagnostics::MATCHED_BY_INCLUDE_PATTERN_0_IN_1,
                        &[&matched_include_spec, &to_file_name(config.config_name())],
                    )
                }
            } else {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::ROOT_FILE_SPECIFIED_FOR_COMPILATION,
                    &[],
                )
            }
        }
        FileIncludeKind::AutomaticTypeDirectiveFile(data) => {
            if !program.options().uses_wildcard_types() {
                if data.package_id.name.is_empty() {
                    new_compiler_diagnostic(
                        program.db,
                        &diagnostics::ENTRY_POINT_OF_TYPE_LIBRARY_0_SPECIFIED_IN_COMPILER_OPTIONS,
                        &[&data.type_reference],
                    )
                } else {
                    new_compiler_diagnostic(program.db,
                        &diagnostics::ENTRY_POINT_OF_TYPE_LIBRARY_0_SPECIFIED_IN_COMPILER_OPTIONS_WITH_PACKAGE_ID_1,
                        &[&data.type_reference, &data.package_id.to_string()],
                    )
                }
            } else if !data.package_id.name.is_empty() {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::ENTRY_POINT_FOR_IMPLICIT_TYPE_LIBRARY_0_WITH_PACKAGE_ID_1,
                    &[&data.type_reference, &data.package_id.to_string()],
                )
            } else {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::ENTRY_POINT_FOR_IMPLICIT_TYPE_LIBRARY_0,
                    &[&data.type_reference],
                )
            }
        }
        FileIncludeKind::LibFile(index) => {
            if let Some(index) = index {
                return new_compiler_diagnostic(
                    program.db,
                    &diagnostics::LIBRARY_0_SPECIFIED_IN_COMPILER_OPTIONS,
                    &[&program.options().lib.as_ref().unwrap()[index]],
                );
            }
            let target = program.options().get_emit_script_target().string();
            if target.is_empty() {
                new_compiler_diagnostic(program.db, &diagnostics::DEFAULT_LIBRARY, &[])
            } else {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::DEFAULT_LIBRARY_FOR_TARGET_0,
                    &[&target],
                )
            }
        }
        // fileInclude.go:209
        FileIncludeKind::ContentMapperSupplemental(source) => {
            let canonical = program.get_source_file_by_path(&source).unwrap();
            new_compiler_diagnostic(
                program.db,
                &diagnostics::SUPPLEMENTAL_VIRTUAL_FILE_PRODUCED_BY_THE_CONTENT_MAPPER_FOR_FILE_0,
                &[&to_file_name(canonical.file_name())],
            )
        }
    }
}

fn compute_reference_file_diagnostic<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
    to_file_name: &dyn Fn(&str) -> String,
) -> P<'db, Diagnostic<'db>> {
    let reference_location = program.include_processor.get_reference_location(r, program);
    let reference_text = reference_location.text();
    let file_name = to_file_name(reference_location.file.file_name());
    let package_id = &reference_location.package_id;
    match r.as_referenced_file_data().kind {
        ReferenceKind::Import => {
            if !reference_location.is_synthetic {
                if package_id.name.is_empty() {
                    new_compiler_diagnostic(
                        program.db,
                        &diagnostics::IMPORTED_VIA_0_FROM_FILE_1,
                        &[&reference_text, &file_name],
                    )
                } else {
                    new_compiler_diagnostic(
                        program.db,
                        &diagnostics::IMPORTED_VIA_0_FROM_FILE_1_WITH_PACKAGE_ID_2,
                        &[&reference_text, &file_name, &package_id.to_string()],
                    )
                }
            } else if r.as_referenced_file_data().synthetic == SyntheticImportKind::Helpers {
                if package_id.name.is_empty() {
                    new_compiler_diagnostic(program.db,
                        &diagnostics::IMPORTED_VIA_0_FROM_FILE_1_TO_IMPORT_IMPORT_HELPERS_AS_SPECIFIED_IN_COMPILER_OPTIONS,
                        &[&reference_text, &file_name],
                    )
                } else {
                    new_compiler_diagnostic(program.db,
                        &diagnostics::IMPORTED_VIA_0_FROM_FILE_1_WITH_PACKAGE_ID_2_TO_IMPORT_IMPORT_HELPERS_AS_SPECIFIED_IN_COMPILER_OPTIONS,
                        &[&reference_text, &file_name, &package_id.to_string()],
                    )
                }
            } else if !package_id.name.is_empty() {
                new_compiler_diagnostic(program.db,
                    &diagnostics::IMPORTED_VIA_0_FROM_FILE_1_WITH_PACKAGE_ID_2_TO_IMPORT_JSX_AND_JSXS_FACTORY_FUNCTIONS,
                    &[&reference_text, &file_name, &package_id.to_string()],
                )
            } else {
                new_compiler_diagnostic(program.db,
                    &diagnostics::IMPORTED_VIA_0_FROM_FILE_1_TO_IMPORT_JSX_AND_JSXS_FACTORY_FUNCTIONS,
                    &[&reference_text, &file_name],
                )
            }
        }
        ReferenceKind::ReferenceFile => new_compiler_diagnostic(
            program.db,
            &diagnostics::REFERENCED_VIA_0_FROM_FILE_1,
            &[&reference_text, &file_name],
        ),
        ReferenceKind::TypeReferenceDirective => {
            if package_id.name.is_empty() {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::TYPE_LIBRARY_REFERENCED_VIA_0_FROM_FILE_1,
                    &[&reference_text, &file_name],
                )
            } else {
                new_compiler_diagnostic(
                    program.db,
                    &diagnostics::TYPE_LIBRARY_REFERENCED_VIA_0_FROM_FILE_1_WITH_PACKAGE_ID_2,
                    &[&reference_text, &file_name, &package_id.to_string()],
                )
            }
        }
        ReferenceKind::LibReferenceDirective => new_compiler_diagnostic(
            program.db,
            &diagnostics::LIBRARY_REFERENCED_VIA_0_FROM_FILE_1,
            &[&reference_text, &file_name],
        ),
    }
}

pub fn to_related_info<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
) -> Option<P<'db, Diagnostic<'db>>> {
    if r.is_referenced_file() {
        return compute_reference_file_related_info(r, program);
    }
    let config_file = program.opts.config.config_file.as_ref()?;
    let config = program.opts.config;
    let config_source_file = config_file.source_file;
    match r.kind {
        FileIncludeKind::RootFile(index) => {
            let file_name = tspath::get_normalized_absolute_path(
                &config.file_names()[index],
                program.get_current_directory(),
            );
            let matched_file_spec = config.get_matched_file_spec(&file_name);
            if matched_file_spec.is_empty() {
                let (matched_include_spec, is_default_include_spec) =
                    config.get_matched_include_spec(&file_name);
                if !matched_include_spec.is_empty()
                    && !is_default_include_spec
                    && let Some(include_node) = tsoptions::get_ts_config_prop_array_element_value(
                        Some(config_source_file),
                        "include",
                        &matched_include_spec,
                    )
                {
                    return Some(tsoptions::create_diagnostic_for_node_in_source_file(
                        config_source_file,
                        include_node,
                        &diagnostics::FILE_IS_MATCHED_BY_INCLUDE_PATTERN_SPECIFIED_HERE,
                        &[],
                    ));
                }
            } else if let Some(files_node) = tsoptions::get_ts_config_prop_array_element_value(
                Some(config_source_file),
                "files",
                &matched_file_spec,
            ) {
                return Some(tsoptions::create_diagnostic_for_node_in_source_file(
                    config_source_file,
                    files_node,
                    &diagnostics::FILE_IS_MATCHED_BY_FILES_LIST_SPECIFIED_HERE,
                    &[],
                ));
            }
        }
        FileIncludeKind::AutomaticTypeDirectiveFile(data) => {
            if !program.options().uses_wildcard_types()
                && let Some(types_syntax) = tsoptions::get_options_syntax_by_array_element_value(
                    program.include_processor.get_compiler_options_object_literal_syntax(program),
                    "types",
                    data.type_reference,
                )
            {
                return Some(tsoptions::create_diagnostic_for_node_in_source_file(
                    config_source_file,
                    types_syntax,
                    &diagnostics::FILE_IS_ENTRY_POINT_OF_TYPE_LIBRARY_SPECIFIED_HERE,
                    &[],
                ));
            }
        }
        FileIncludeKind::LibFile(index) => {
            if let Some(index) = index {
                if let Some(lib_syntax) = tsoptions::get_options_syntax_by_array_element_value(
                    program.include_processor.get_compiler_options_object_literal_syntax(program),
                    "lib",
                    &program.options().lib.as_ref().unwrap()[index],
                ) {
                    return Some(tsoptions::create_diagnostic_for_node_in_source_file(
                        config_source_file,
                        lib_syntax,
                        &diagnostics::FILE_IS_LIBRARY_SPECIFIED_HERE,
                        &[],
                    ));
                }
            } else {
                let target = program.options().get_emit_script_target().string();
                if !target.is_empty()
                    && let Some(target_value_syntax) = tsoptions::for_each_property_assignment(
                        program
                            .include_processor
                            .get_compiler_options_object_literal_syntax(program),
                        "target",
                        tsoptions::get_callback_for_finding_property_assignment_by_value(&target),
                        None,
                    )
                {
                    return Some(tsoptions::create_diagnostic_for_node_in_source_file(
                        config_source_file,
                        target_value_syntax,
                        &diagnostics::FILE_IS_DEFAULT_LIBRARY_FOR_TARGET_SPECIFIED_HERE,
                        &[],
                    ));
                }
            }
        }
        // fileInclude.go:293
        FileIncludeKind::ContentMapperSupplemental(_) => return None,
        FileIncludeKind::Referenced { .. } => unreachable!(),
    }
    None
}

fn compute_reference_file_related_info<'db>(
    r: P<'db, FileIncludeReason<'db>>,
    program: &Program<'db>,
) -> Option<P<'db, Diagnostic<'db>>> {
    let reference_location = program.include_processor.get_reference_location(r, program);
    if reference_location.is_synthetic {
        return None;
    }
    Some(match r.as_referenced_file_data().kind {
        ReferenceKind::Import => reference_location.diagnostic_at(
            program.db,
            &diagnostics::FILE_IS_INCLUDED_VIA_IMPORT_HERE,
            &[],
        ),
        ReferenceKind::ReferenceFile => reference_location.diagnostic_at(
            program.db,
            &diagnostics::FILE_IS_INCLUDED_VIA_REFERENCE_HERE,
            &[],
        ),
        ReferenceKind::TypeReferenceDirective => reference_location.diagnostic_at(
            program.db,
            &diagnostics::FILE_IS_INCLUDED_VIA_TYPE_LIBRARY_REFERENCE_HERE,
            &[],
        ),
        ReferenceKind::LibReferenceDirective => reference_location.diagnostic_at(
            program.db,
            &diagnostics::FILE_IS_INCLUDED_VIA_LIBRARY_REFERENCE_HERE,
            &[],
        ),
    })
}
