// session.go handlePrintNode / decodePrintNode / newPrinter and handleFormatNodeForInsertion.
//
// Decoded nodes live in the region owned by `tsrs_api_codec::DecodedNode`; printing (and the synthetic file
// and positioned clone of formatNodeForInsertion) allocate inside that region, which is freed with the
// decoded tree once the text has been copied out.

use tsrs_api_codec::{DecodeError, DecodedNode, DecodedPrint, OriginalNode, decode_nodes};
use tsrs_ast::Kind;
use tsrs_core::TextRange;
use tsrs_core::collections::OrderedMap;
use tsrs_core::json::Value;
use tsrs_printer::PrinterOptions;
use tsrs_printer::emitcontext::SynthesizedComment;
use tsrs_printer::emitflags::EmitFlags;
use tsrs_project::Handle as ProjectHandle;

use crate::batch::base64_decode;
use crate::handler::{ApiError, ApiResult};
use crate::program::resolve_source_file;
use crate::session::Session;
use crate::wire::{Params, s};

/// The base64 and decoding steps of Go `handleFormatNodeForInsertion`.
fn decode<'db>(db: tsrs_compiler::ProgramDb<'db>, encoded: &str) -> ApiResult<DecodedNode<'db>> {
    let data = base64_decode(encoded)
        .map_err(|e| ApiError::client(format!("invalid base64 data: {e}")))?;
    decode_nodes(db, &data).map_err(|e| decode_error(&e))
}

fn decode_error(e: &DecodeError) -> ApiError {
    ApiError::client(format!("failed to decode AST: {e}"))
}

/// proto.go `PrintEmitNode`: the emit flags and synthetic comments a client attaches to one node (by index).
#[derive(Clone, Debug, Default)]
pub struct PrintEmitNode {
    pub emit_flags: u32,
    pub leading_comments: Vec<PrintSynthesizedComment>,
    pub trailing_comments: Vec<PrintSynthesizedComment>,
}

/// proto.go `PrintSynthesizedComment`.
#[derive(Clone, Debug, Default)]
pub struct PrintSynthesizedComment {
    pub kind: i32,
    pub text: String,
    pub has_trailing_new_line: bool,
    pub has_leading_new_line: bool,
}

/// `PrintNodeParams.EmitNodes` (`map[int]*PrintEmitNode`).
///
/// Member names are node indices and a null member is a nil entry. `predecode` has checked the names and values the
/// way Go's decoder does.
fn emit_nodes(v: &Value) -> ApiResult<OrderedMap<i64, Option<PrintEmitNode>>> {
    let mut emit_nodes = OrderedMap::default();
    let Value::Object(o) = v else {
        return Ok(emit_nodes);
    };
    for (key, item) in o {
        let index = key
            .parse::<i64>()
            .map_err(|_| ApiError::invalid_request("emitNodes keys must be integers"))?;
        let emit_node = match item {
            Value::Null => None,
            _ => Some(print_emit_node(Params(item))?),
        };
        emit_nodes.insert(index, emit_node);
    }
    Ok(emit_nodes)
}

fn print_emit_node(p: Params) -> ApiResult<PrintEmitNode> {
    let comments = |key: &str| -> ApiResult<Vec<PrintSynthesizedComment>> {
        p.array(key)?.iter().map(|v| print_synthesized_comment(Params(v))).collect()
    };
    Ok(PrintEmitNode {
        emit_flags: u32::try_from(p.u64("emitFlags")?)
            .map_err(|_| ApiError::invalid_request("emitFlags exceeds uint32"))?,
        leading_comments: comments("leadingComments")?,
        trailing_comments: comments("trailingComments")?,
    })
}

/// A null element is the zero value, as in Go.
fn print_synthesized_comment(p: Params) -> ApiResult<PrintSynthesizedComment> {
    let kind = match p.get("kind") {
        // int32 range and syntax were checked by `predecode`.
        Value::Number(n) => *n as i32,
        Value::Null => 0,
        _ => return Err(ApiError::invalid_request("kind must be an integer")),
    };
    Ok(PrintSynthesizedComment {
        kind,
        text: p.str("text")?.to_string(),
        has_trailing_new_line: p.bool("hasTrailingNewLine")?,
        has_leading_new_line: p.bool("hasLeadingNewLine")?,
    })
}

fn map_comments(comments: &[PrintSynthesizedComment]) -> Vec<SynthesizedComment> {
    comments
        .iter()
        .map(|c| SynthesizedComment {
            kind: Kind::from_i16(c.kind as i16),
            loc: TextRange::synthetic(),
            has_leading_new_line: c.has_leading_new_line,
            has_trailing_new_line: c.has_trailing_new_line,
            text: c.text.clone(),
        })
        .collect()
}

/// proto.go `PrintOriginalNode`: a parsed node, by the index of its source file in `originalFiles` and its index
/// within that file.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrintOriginalNode {
    pub file: u32,
    pub index: u32,
}

/// `PrintNodeParams.OriginalNodes` (`map[int]*PrintOriginalNode`), like `emit_nodes`.
fn original_nodes(v: &Value) -> ApiResult<OrderedMap<i64, Option<PrintOriginalNode>>> {
    let mut original_nodes = OrderedMap::default();
    let Value::Object(o) = v else {
        return Ok(original_nodes);
    };
    for (key, item) in o {
        let index = key
            .parse::<i64>()
            .map_err(|_| ApiError::invalid_request("originalNodes keys must be integers"))?;
        let original = if matches!(item, Value::Null) {
            None
        } else {
            let p = Params(item);
            let u32_field = |key: &str| {
                u32::try_from(p.u64(key)?)
                    .map_err(|_| ApiError::invalid_request(format!("{key} exceeds uint32")))
            };
            Some(PrintOriginalNode { file: u32_field("file")?, index: u32_field("index")? })
        };
        original_nodes.insert(index, original);
    }
    Ok(original_nodes)
}

/// Go `decodePrintNode`.
///
/// Validate wire metadata before attaching it to the decoded tree.
pub fn decode_print_node<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    encoded: &str,
    emit_nodes: &OrderedMap<i64, Option<PrintEmitNode>>,
) -> ApiResult<DecodedPrint<'db>> {
    let data = base64_decode(encoded)
        .map_err(|e| ApiError::client(format!("invalid base64 data: {e}")))?;
    for (index, emit_node) in emit_nodes {
        let Some(emit_node) = emit_node else {
            continue;
        };
        for comments in [&emit_node.leading_comments, &emit_node.trailing_comments] {
            for comment in comments {
                if comment.kind != Kind::SingleLineCommentTrivia as i32
                    && comment.kind != Kind::MultiLineCommentTrivia as i32
                {
                    return Err(ApiError::client(format!(
                        "invalid synthetic comment kind {} for node {index}",
                        comment.kind
                    )));
                }
            }
        }
    }
    let decoded = DecodedPrint::new(db, decode_nodes(db, &data).map_err(|e| decode_error(&e))?);
    for (&index, emit) in emit_nodes {
        if let Some(emit) = emit
            && let Ok(index) = usize::try_from(index)
            && decoded.set_emit_node(
                index,
                // InternalSymbolName is local to tsrs and has no meaning on the wire.
                EmitFlags::from_bits_retain(emit.emit_flags) - EmitFlags::InternalSymbolName,
                map_comments(&emit.leading_comments),
                map_comments(&emit.trailing_comments),
            )
        {
            continue;
        }
        return Err(ApiError::client("emitNodes had indices outside of the actual parsed nodes"));
    }
    Ok(decoded)
}

/// The rest of Go `handlePrintNode`, once the originals are resolved.
fn print_node<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    p: Params,
    originals: &[(i64, OriginalNode<'db, '_>)],
) -> ApiResult<Value> {
    let decoded = decode_print_node(db, p.str("data")?, &emit_nodes(p.get("emitNodes"))?)?;
    let options = PrinterOptions {
        preserve_source_newlines: p.bool("preserveSourceNewlines")?,
        never_ascii_escape: p.bool("neverAsciiEscape")?,
        terminate_unterminated_literals: p.bool("terminateUnterminatedLiterals")?,
        ..Default::default()
    };
    let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decoded.print_originals(db, options, originals)
    }));
    match text {
        Ok(text) => Ok(s(text)),
        Err(panic) => {
            Err(ApiError::internal(format!("panic: {}", go_kind_text(&panic_message(&*panic)))))
        }
    }
}

impl<'db> Session<'db> {
    pub(crate) fn handle_print_node(&self, p: Params) -> ApiResult<Value> {
        let config = tsrs_tsoptions::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config);
        let nodes = original_nodes(p.get("originalNodes"))?;
        if nodes.is_empty() {
            return print_node(db, p, &[]);
        }
        // Go resolvePrintOriginals. Acquire each file at most once, including
        // misses. Finish filling the vector before borrowing any of its leases.
        let files = match p.get("originalFiles") {
            Value::Array(files) => files.as_slice(),
            _ => &[],
        };
        // Originals may be from independent histories. Rebuild each referenced
        // tree at most once from the exact leased text and parse options. The
        // printer, its node links and the decoded client tree all stay local.
        let mut sources = vec![None; files.len()];
        for (&index, original) in &nodes {
            let Some(original) = original else {
                continue;
            };
            let file = original.file as usize;
            if file >= files.len() {
                return Err(ApiError::client(format!(
                    "original node {index} references file {} outside of originalFiles",
                    original.file
                )));
            }
            sources[file].get_or_insert_with(|| {
                self.with_source(&files[file], |source| {
                    tsrs_parser::parse_source_file(
                        db,
                        source.parse_options().clone(),
                        source.text(),
                        source.script_kind(),
                    )
                })
            });
        }
        let mut originals = Vec::with_capacity(nodes.len());
        for (index, original) in nodes {
            if let Some(original) = original
                && let Some(Some(file)) = &sources[original.file as usize]
                && let Ok(node) = tsrs_api_codec::LeasedSource::new(file).node(original.index)
            {
                originals.push((index, node));
            }
        }
        print_node(db, p, &originals)
    }

    pub(crate) fn handle_format_node_for_insertion(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        p: Params,
    ) -> ApiResult<Value> {
        let sd = self.snapshot_data(p.u64("snapshot")?)?;
        let program = sd.get_program(ProjectHandle(p.u64("project")?))?;
        let target = resolve_source_file(&program, &p.document("file")?)?;
        let decoded = decode(db, p.str("data")?)?;
        let position = u32::try_from(p.u64("position")?)
            .map_err(|_| ApiError::invalid_request("position exceeds uint32"))?;
        let pos = target.get_position_map().utf16_to_utf8(position);
        let format_options = sd.snapshot.user_preferences().format_code_settings.clone();
        let text = decoded.format_for_insertion(target, pos, format_options);
        Ok(s(text))
    }
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(std::string::ToString::to_string))
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// The printer's panics print a node kind with `{:?}` (`TypeLiteral`); Go's `%v` of `ast.Kind` prints
/// `KindTypeLiteral`. Rewrites a trailing kind name in the recovered message only (printer output itself is
/// unchanged).
#[expect(
    clippy::too_long_first_doc_paragraph,
    reason = "Public for the integration tests; the comment keeps its upstream wording."
)]
pub fn go_kind_text(message: &str) -> String {
    if let Some((head, tail)) = message.rsplit_once(": ") {
        let is_kind_name = !tail.is_empty()
            && tail.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && tail.chars().all(|c| c.is_ascii_alphanumeric());
        if is_kind_name && !tail.starts_with("Kind") {
            return format!("{head}: Kind{tail}");
        }
    }
    message.to_string()
}
