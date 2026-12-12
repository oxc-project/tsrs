//! Port of the pinned `tsc/internal/api/encoder/stringtable.go`.

use std::borrow::Cow;

use tsrs_ast::Kind;
use tsrs_core::TextPos;

/// String offsets + string data sections.
///
/// Strings that equal the slice of file text at their node's position are stored as a range of the file text;
/// everything else is appended after it. All offsets are UTF-8 (WTF-8) byte offsets into the string data
/// section, exactly as the pinned Go encoder writes them.
pub struct StringTable<'a> {
    file_text: Cow<'a, [u8]>,
    other_strings: Vec<u8>,
    /// pos/end pairs
    offsets: Vec<u32>,
}

impl<'a> StringTable<'a> {
    pub(crate) fn new(file_text: Cow<'a, [u8]>, string_count: usize) -> StringTable<'a> {
        StringTable {
            file_text,
            other_strings: Vec::new(),
            offsets: Vec::with_capacity(string_count * 2),
        }
    }

    /// Match the Go byte string against raw source, not the internal cooked value.
    pub(crate) fn add_js_string(
        &mut self,
        text: &str,
        kind: Kind,
        pos: impl Into<TextPos>,
        end: impl Into<TextPos>,
    ) -> u32 {
        self.add_bytes(
            &tsrs_core::stringutil::js_string_as_wtf8(text),
            kind,
            pos.into(),
            end.into(),
        )
    }

    pub(crate) fn add(
        &mut self,
        text: &str,
        kind: Kind,
        pos: impl Into<TextPos>,
        end: impl Into<TextPos>,
    ) -> u32 {
        self.add_bytes(text.as_bytes(), kind, pos.into(), end.into())
    }

    fn add_bytes(&mut self, text: &[u8], kind: Kind, pos: TextPos, end: TextPos) -> u32 {
        let index = self.offsets.len() as u32;
        if kind == Kind::SourceFile {
            // Go appends uint32(pos), uint32(end): a synthesized file (decoded from a client encoding) has -1.
            self.offsets.push(pos.source_offset().unwrap_or(u32::MAX));
            self.offsets.push(match end.source_offset() {
                Some(_) if matches!(self.file_text, Cow::Owned(_)) => self.file_text.len() as u32,
                offset => offset.unwrap_or(u32::MAX),
            });
            return index;
        }
        // A client source containing raw surrogates has different in-memory and wire offsets.
        if matches!(self.file_text, Cow::Owned(_)) {
            return self.append(text, index);
        }
        let Some((pos, end)) = pos.source_offset().zip(end.source_offset()) else {
            return self.append(text, index);
        };
        if end > pos && end as usize <= self.file_text.len() {
            // pos includes leading trivia, but we can usually infer the actual start of the
            // string from the kind and end
            let end_offset = usize::from(matches!(
                kind,
                Kind::StringLiteral | Kind::TemplateTail | Kind::NoSubstitutionTemplateLiteral
            ));
            let end = end as usize - end_offset;
            // Go would panic when the text starts before the file (it never happens for parsed nodes); fall back to appending.
            if let Some(start) =
                end.checked_sub(text.len()).filter(|&start| &self.file_text[start..end] == text)
            {
                self.offsets.push(u32::try_from(start).expect("string table offset exceeds u32"));
                self.offsets.push(u32::try_from(end).expect("string table offset exceeds u32"));
                return index;
            }
        }
        // no exact match, so we need to add it to the string table
        self.append(text, index)
    }

    fn append(&mut self, text: &[u8], index: u32) -> u32 {
        let offset = self.file_text.len() + self.other_strings.len();
        self.other_strings.extend_from_slice(text);
        self.offsets.push(offset as u32);
        self.offsets.push((offset + text.len()) as u32);
        index
    }

    /// Number of uint32 entries in the string offsets section.
    pub(crate) fn offsets_len(&self) -> usize {
        self.offsets.len()
    }

    pub(crate) fn string_length(&self) -> usize {
        self.file_text.len() + self.other_strings.len()
    }

    fn encoded_length(&self) -> usize {
        self.offsets.len() * 4 + self.string_length()
    }

    /// Appends the string offsets section followed by the string data section.
    pub(crate) fn encode_into(&self, out: &mut Vec<u8>) {
        out.reserve(self.encoded_length());
        out.extend(self.offsets.iter().flat_map(|&o| o.to_le_bytes()));
        out.extend_from_slice(&self.file_text);
        out.extend_from_slice(&self.other_strings);
    }
}
