//! The declaration text that `EmitOptions::shape_text` asks for, and which of its characters are code.
//!
//! The printer puts comments in it (`tsrs_checker::shapetext`). A string, a template or a doc comment of the source can
//! have the same characters, and must be compared as it is: only a scanner can tell them apart.

use std::ops::Range;

use tsrs_ast::Kind;
use tsrs_core::alloc_str;
use tsrs_core::arena::Region;
use tsrs_core::tspath;
use tsrs_scanner::Scanner;

/// A comment of the printer that has to be read: it depends on where the project is, or on the rest of the text.
pub(super) enum Mark<'a> {
    /// The name of something, and the file it comes from.
    Module { name: &'a str, file: &'a str },
    /// The number of a type, which a later one with the same number repeats.
    Type(u32),
}

impl Mark<'_> {
    fn new(comment: &str) -> Option<Mark<'_>> {
        let comment = comment.strip_prefix("/*")?.strip_suffix("*/")?;
        if let Some(mark) = comment.strip_prefix("module:") {
            let (name, file) = mark.split_once(':')?;
            // The printer writes an absolute path. A comment of the source can look the same otherwise.
            return tspath::path_is_absolute(file).then_some(Mark::Module { name, file });
        }
        comment.strip_prefix('#')?.parse().ok().map(Mark::Type)
    }
}

pub(super) struct Printed<'a> {
    pub(super) text: &'a str,
    marks: Vec<(Range<usize>, Mark<'a>)>,
    /// The strings, the texts of templates and the comments, in order.
    not_code: Vec<Range<usize>>,
}

impl<'a> Printed<'a> {
    pub(super) fn new(text: &'a str) -> Printed<'a> {
        let mut printed = Printed { text, marks: Vec::new(), not_code: Vec::new() };
        let region = Region::new_scratch(64 << 10);
        let _scope = region.enter_scratch();
        let mut scanner = Scanner::new();
        scanner.set_text(alloc_str(text));
        scanner.set_skip_trivia(false);
        // For each open brace, whether a template goes on after it.
        let mut braces: Vec<bool> = Vec::new();
        loop {
            let mut token = scanner.scan();
            if token == Kind::CloseBraceToken && braces.pop() == Some(true) {
                token = scanner.re_scan_template_token(false /*isTaggedTemplate*/);
            }
            match token {
                Kind::EndOfFile => return printed,
                Kind::OpenBraceToken => braces.push(false),
                Kind::TemplateHead | Kind::TemplateMiddle => braces.push(true),
                _ => {}
            }
            if matches!(
                token,
                Kind::StringLiteral
                    | Kind::NoSubstitutionTemplateLiteral
                    | Kind::TemplateHead
                    | Kind::TemplateMiddle
                    | Kind::TemplateTail
                    | Kind::SingleLineCommentTrivia
                    | Kind::MultiLineCommentTrivia
            ) {
                let range = scanner.token_start() as usize..scanner.token_end() as usize;
                if token == Kind::MultiLineCommentTrivia
                    && let Some(mark) = Mark::new(&text[range.clone()])
                {
                    printed.marks.push((range.clone(), mark));
                }
                printed.not_code.push(range);
            }
        }
    }

    pub(super) fn marks_in(&self, range: &Range<usize>) -> &[(Range<usize>, Mark<'a>)] {
        let position = |at: usize| self.marks.partition_point(|(mark, _)| mark.start < at);
        &self.marks[position(range.start)..position(range.end)]
    }

    /// Whether the text has `code`, and not only inside a string or a comment.
    pub(super) fn has_code(&self, code: &str) -> bool {
        self.text.match_indices(code).any(|(at, _)| {
            let next = self.not_code.partition_point(|range| range.end <= at);
            self.not_code.get(next).is_none_or(|range| at < range.start)
        })
    }
}

/// Adds a [`Mark::Module`] to `out`, with `file` relative to the project. It is still a comment, so no text of the source
/// that is not one can be the same.
pub(super) fn write_module_mark(out: &mut String, name: &str, file: &str) {
    out.extend(["/*module:", name, ":", file, "*/"]);
}
