// session.go handlePrintNode / decodePrintNode / newPrinter and handleFormatNodeForInsertion.
//
// Decoded nodes live in the region owned by `tsrs_api_codec::DecodedNode`; printing (and the synthetic file
// and positioned clone of formatNodeForInsertion) allocate inside that region, which is freed with the
// decoded tree once the text has been copied out.

use tsrs_api_codec::{DecodeError, DecodedNode, decode_nodes, decode_nodes_with_callback};
use tsrs_ast::{Kind, Node};
use tsrs_core::collections::OrderedMap;
use tsrs_core::json::Value;
use tsrs_core::{P, TextRange};
use tsrs_printer::emitcontext::{EmitContext, SynthesizedComment, new_emit_context};
use tsrs_printer::emitflags::EmitFlags;
use tsrs_printer::{PrintHandlers, PrinterOptions, new_printer};
use tsrs_project::{Handle as ProjectHandle, SourceFileLease};

use crate::batch::base64_decode;
use crate::handler::{ApiError, ApiResult};
use crate::program::resolve_source_file;
use crate::session::Session;
use crate::wire::{Params, s};

/// The base64 and decoding steps of Go `handleFormatNodeForInsertion`.
///
/// A Go decoder panic surfaces like the Go server's recovered panic.
fn decode(encoded: &str) -> ApiResult<DecodedNode> {
    let data = base64_decode(encoded)
        .map_err(|e| ApiError::client(format!("invalid base64 data: {e}")))?;
    decode_nodes(&data).map_err(decode_error)
}

fn decode_error(e: DecodeError) -> ApiError {
    match e {
        DecodeError::GoDecoderPanic(m) => ApiError::internal(format!("panic: {m}")),
        e => ApiError::client(format!("failed to decode AST: {e}")),
    }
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
/// A Go decoder panic surfaces like the Go server's recovered panic. The emit context is created when the decoder
/// reports the first node, so it lives in the decoded tree's region and is freed with it. A decoded node takes its
/// entry in `originals` as its original when the kinds match, except a source file, which stays its own original so
/// that emit flags the client set on it are not hidden behind the cached file.
pub fn decode_print_node(
    encoded: &str,
    emit_nodes: &OrderedMap<i64, Option<PrintEmitNode>>,
    originals: &OrderedMap<i64, P<Node>>,
) -> ApiResult<(DecodedNode, P<EmitContext>)> {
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
    let mut emit_context = None;
    let mut used_emit_nodes = 0;
    let decoded = decode_nodes_with_callback(
        &data,
        Some(&mut |node: P<Node>, index: usize| {
            let emit_context = *emit_context.get_or_insert_with(new_emit_context);
            let Ok(index) = i64::try_from(index) else {
                return;
            };
            if let Some(&original) = originals.get(&index)
                && original.kind() == node.kind()
                && !tsrs_ast::is_source_file(node)
            {
                emit_context.set_original(node, original);
            }
            let Some(Some(emit_node)) = emit_nodes.get(&index) else {
                return;
            };
            used_emit_nodes += 1;
            // InternalSymbolName is a tsrs-only flag, not one of Go's: its bit means nothing to Go's printer.
            emit_context.set_emit_flags(
                node,
                EmitFlags::from_bits_retain(emit_node.emit_flags) - EmitFlags::InternalSymbolName,
            );
            if !emit_node.leading_comments.is_empty() {
                let leading_comments = map_comments(&emit_node.leading_comments);
                emit_context.set_synthetic_leading_comments(node, leading_comments);
            }
            if !emit_node.trailing_comments.is_empty() {
                let trailing_comments = map_comments(&emit_node.trailing_comments);
                emit_context.set_synthetic_trailing_comments(node, trailing_comments);
            }
        }),
    )
    .map_err(decode_error)?;
    if used_emit_nodes != emit_nodes.len() {
        return Err(ApiError::client("emitNodes had indices outside of the actual parsed nodes"));
    }
    Ok((decoded, emit_context.expect("a decoded tree has a root node")))
}

/// The rest of Go `handlePrintNode`, once the originals are resolved.
fn print_node(p: Params, originals: &OrderedMap<i64, P<Node>>) -> ApiResult<Value> {
    let (decoded, emit_context) =
        decode_print_node(p.str("data")?, &emit_nodes(p.get("emitNodes"))?, originals)?;
    let options = PrinterOptions {
        preserve_source_newlines: p.bool("preserveSourceNewlines")?,
        never_ascii_escape: p.bool("neverAsciiEscape")?,
        terminate_unterminated_literals: p.bool("terminateUnterminatedLiterals")?,
        ..Default::default()
    };
    let text = {
        let _scope = decoded.region().enter();
        let node = decoded.root();
        let source_file = tsrs_ast::is_source_file(node).then(|| node.as_source_file_p());
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            new_printer(options, PrintHandlers::default(), Some(emit_context))
                .emit(node, source_file)
        }))
    };
    drop(decoded);
    match text {
        Ok(text) => Ok(s(text)),
        Err(panic) => {
            Err(ApiError::internal(format!("panic: {}", go_kind_text(&panic_message(&*panic)))))
        }
    }
}

impl Session {
    /// Go `resolvePrintOriginals`: the parsed nodes that printed nodes were created from, with the leases that keep
    /// their source files alive until printing is finished (the caller releases them). Originals whose source files
    /// are no longer cached are skipped.
    fn resolve_print_originals(
        &self,
        files: &Value,
        nodes: &OrderedMap<i64, Option<PrintOriginalNode>>,
    ) -> ApiResult<(OrderedMap<i64, P<Node>>, Vec<SourceFileLease>)> {
        let mut originals = OrderedMap::default();
        if nodes.is_empty() {
            return Ok((originals, Vec::new()));
        }
        let files = match files {
            Value::Array(files) => files.as_slice(),
            _ => &[],
        };
        let mut leases: Vec<Option<Option<SourceFileLease>>> = files.iter().map(|_| None).collect();
        let release = |leases: Vec<Option<Option<SourceFileLease>>>| {
            leases.into_iter().flatten().flatten().for_each(|lease| lease.release());
        };
        for (&index, original) in nodes {
            let Some(original) = original else {
                continue;
            };
            let file = original.file as usize;
            if file >= files.len() {
                release(leases);
                return Err(ApiError::client(format!(
                    "original node {index} references file {} outside of originalFiles",
                    original.file
                )));
            }
            let lease = leases[file]
                .get_or_insert_with(|| self.acquire_cached_source_file(&files[file]).ok());
            let Some(lease) = lease else {
                continue;
            };
            let table = self.node_index_table(lease.source_file());
            if original.index != 0
                && (original.index as usize) < table.len()
                && let Some(parsed) = table.node(original.index)
            {
                originals.insert(index, parsed);
            }
        }
        Ok((originals, leases.into_iter().flatten().flatten().collect()))
    }

    pub(crate) fn handle_print_node(&self, p: Params) -> ApiResult<Value> {
        let (originals, leases) = self.resolve_print_originals(
            p.get("originalFiles"),
            &original_nodes(p.get("originalNodes"))?,
        )?;
        let result = print_node(p, &originals);
        leases.iter().for_each(SourceFileLease::release);
        result
    }

    pub(crate) fn handle_format_node_for_insertion(&self, p: Params) -> ApiResult<Value> {
        let sd = self.snapshot_data(p.u64("snapshot")?)?;
        let program = sd.get_program(ProjectHandle(p.u64("project")?))?;
        let target = resolve_source_file(program, &p.document("file")?)?;
        let decoded = decode(p.str("data")?)?;
        let position = u32::try_from(p.u64("position")?)
            .map_err(|_| ApiError::invalid_request("position exceeds uint32"))?;
        let pos = target.get_position_map().utf16_to_utf8(position);
        let format_options = sd.snapshot.user_preferences().format_code_settings.clone();
        let new_line = format_options.new_line_character.clone();
        let text = {
            let _scope = decoded.region().enter();
            let node = decoded.root();
            let factory = tsrs_ast::new_node_factory(tsrs_ast::NodeFactoryHooks::default());
            let (text, node_with_pos) = tsrs_printer::print_and_position_node(
                &factory,
                node,
                None,
                &new_line,
                usize::try_from(format_options.indent_size).expect("indent size is negative"),
                None,
            );
            let synthetic = tsrs_printer::create_synthetic_source_file(
                &factory,
                &text,
                target.parse_options().clone(),
            );
            let at_line_start =
                tsrs_ls::format::get_line_start_position_for_position(pos, target) == pos;
            let initial =
                tsrs_ls::format::get_indentation(pos, target, &format_options, at_line_start);
            let delta = if format_options.indent_size != 0
                && tsrs_ls::format::should_indent_child_node(
                    &format_options,
                    node,
                    None,
                    None,
                    false,
                ) {
                format_options.indent_size
            } else {
                0
            };
            let ctx = tsrs_ls::format::with_format_code_settings(
                &tsrs_ls::format::FormatContext::default(),
                format_options,
                &new_line,
            );
            let changes = tsrs_ls::format::format_node_given_indentation(
                &ctx,
                node_with_pos,
                synthetic,
                target.language_variant(),
                initial,
                delta,
            );
            tsrs_core::apply_bulk_edits(&text, &changes)
        };
        drop(decoded);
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
