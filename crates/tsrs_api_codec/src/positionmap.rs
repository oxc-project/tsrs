//! Preserves Go's UTF-8 and UTF-16 position-mapping semantics.
//!
//! Like the pinned Go `ast.PositionMap`, a lone surrogate counts as one UTF-16 unit.
//! Raw UTF-8 source and cooked API source have different byte offsets.

use tsrs_core::stringutil::decode_js_string_rune_bytes;

#[derive(Clone, Copy, Debug)]
struct Entry {
    utf8_pos: i64,
    delta: i64,
}

#[derive(Clone, Debug, Default)]
pub struct PositionMap {
    ascii_only: bool,
    entries: Vec<Entry>,
}

impl PositionMap {
    /// Go `ComputePositionMap`.
    pub(crate) fn compute(text: &str) -> PositionMap {
        Self::for_source(text, false)
    }

    pub(crate) fn for_source(text: &str, cooked: bool) -> PositionMap {
        let bytes = text.as_bytes();
        let mut entries = Vec::new();
        let mut delta = 0i64;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] < 0x80 {
                i += 1;
                continue;
            }
            let (r, size) = if cooked {
                decode_js_string_rune_bytes(&bytes[i..])
            } else {
                tsrs_core::stringutil::decode_rune(&bytes[i..])
            };
            let size = size.max(1);
            let utf16_size = if r >= 0x10000 { 2 } else { 1 };
            delta += size as i64 - utf16_size;
            entries.push(Entry { utf8_pos: (i + size) as i64, delta });
            i += size;
        }
        PositionMap { ascii_only: entries.is_empty(), entries }
    }

    /// Go `IsAsciiOnly`: UTF-8 and UTF-16 offsets are identical.
    pub(crate) fn is_ascii_only(&self) -> bool {
        self.ascii_only
    }

    /// Go `UTF8ToUTF16`.
    pub(crate) fn utf8_to_utf16(&self, utf8_offset: i64) -> i64 {
        if self.ascii_only {
            return utf8_offset;
        }
        let lo = self.entries.partition_point(|e| e.utf8_pos <= utf8_offset);
        if lo == 0 {
            return utf8_offset;
        }
        utf8_offset - self.entries[lo - 1].delta
    }

    /// Go `UTF16ToUTF8`.
    pub(crate) fn utf16_to_utf8(&self, utf16_offset: i64) -> i64 {
        if self.ascii_only {
            return utf16_offset;
        }
        // The last entry whose character ends at or before the offset; `utf8_pos - delta` is that end in UTF-16.
        let lo = self.entries.partition_point(|e| e.utf8_pos - e.delta <= utf16_offset);
        if lo == 0 {
            return utf16_offset;
        }
        utf16_offset + self.entries[lo - 1].delta
    }
}
