// Package stringutil Exports common rune utilities for parsing and emitting javascript

use std::borrow::Cow;

use super::rangetable::{Rune, decode_last_rune, decode_rune, push_rune};

pub fn is_white_space_like(ch: Rune) -> bool {
    is_white_space_single_line(ch) || is_line_break(ch)
}

pub fn is_white_space_single_line(ch: Rune) -> bool {
    // Note: nextLine is in the Zs space, and should be considered to be a whitespace.
    // It is explicitly not a line-break as it isn't in the exact set specified by EcmaScript.
    matches!(
        ch,
        0x20 // space
        | 0x09 // tab
        | 0x0B // verticalTab
        | 0x0C // formFeed
        | 0x0085 // nextLine
        | 0x00A0 // nonBreakingSpace
        | 0x1680 // ogham
        | 0x2000 // enQuad
        | 0x2001 // emQuad
        | 0x2002 // enSpace
        | 0x2003 // emSpace
        | 0x2004 // threePerEmSpace
        | 0x2005 // fourPerEmSpace
        | 0x2006 // sixPerEmSpace
        | 0x2007 // figureSpace
        | 0x2008 // punctuationEmSpace
        | 0x2009 // thinSpace
        | 0x200A // hairSpace
        | 0x200B // zeroWidthSpace
        | 0x202F // narrowNoBreakSpace
        | 0x205F // mathematicalSpace
        | 0x3000 // ideographicSpace
        | 0xFEFF // byteOrderMark
    )
}

pub fn is_line_break(ch: Rune) -> bool {
    // ES5 7.3:
    // The ECMAScript line terminator characters are listed in Table 3.
    //     Table 3: Line Terminator Characters
    //     Code Unit Value     Name                    Formal Name
    //     \u000A              Line Feed               <LF>
    //     \u000D              Carriage Return         <CR>
    //               Line separator          <LS>
    //               Paragraph separator     <PS>
    // Only the characters in Table 3 are treated as line terminators. Other new line or line
    // breaking characters are treated as white space but not as line terminators.
    matches!(
        ch,
        0x0A // lineFeed
        | 0x0D // carriageReturn
        | 0x2028 // lineSeparator
        | 0x2029 // paragraphSeparator
    )
}

pub fn contains_line_break(text: &str) -> bool {
    text.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
}

pub fn is_digit(ch: Rune) -> bool {
    ch >= '0' as Rune && ch <= '9' as Rune
}

pub fn is_octal_digit(ch: Rune) -> bool {
    ch >= '0' as Rune && ch <= '7' as Rune
}

pub fn is_hex_digit(ch: Rune) -> bool {
    ch >= '0' as Rune && ch <= '9' as Rune
        || ch >= 'A' as Rune && ch <= 'F' as Rune
        || ch >= 'a' as Rune && ch <= 'f' as Rune
}

pub fn is_ascii_letter(ch: Rune) -> bool {
    ch >= 'A' as Rune && ch <= 'Z' as Rune || ch >= 'a' as Rune && ch <= 'z' as Rune
}

pub fn split_lines(text: &str) -> Vec<&str> {
    text.split_terminator('\n')
        .flat_map(|line| line.strip_suffix('\r').unwrap_or(line).split('\r'))
        .collect()
}

pub fn guess_indentation(lines: &[&str]) -> usize {
    const MAX_SMI_X86: usize = 0x3fff_ffff;
    let mut indentation = MAX_SMI_X86;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() && i < indentation {
            let (ch, size) = decode_rune(&bytes[i..]);
            if !is_white_space_like(ch) {
                break;
            }
            i += size;
        }
        if i < indentation {
            indentation = i;
        }
        if indentation == 0 {
            return 0;
        }
    }
    if indentation == MAX_SMI_X86 {
        return 0;
    }
    indentation
}

// https://tc39.es/ecma262/multipage/global-object.html#sec-encodeuri-uri
pub fn encode_uri(s: &str) -> String {
    let mut builder = String::new();
    builder.extend(s.bytes().flat_map(|b| {
        {
            if should_escape_for_encode_uri(b) {
                [
                    Some('%'),
                    Some(UPPERHEX[(b >> 4) as usize] as char),
                    Some(UPPERHEX[(b & 0x0f) as usize] as char),
                ]
            } else {
                [Some(b as char), None, None]
            }
        }
        .into_iter()
        .flatten()
    }));
    builder
}

const UPPERHEX: &[u8] = b"0123456789ABCDEF";

fn should_escape_for_encode_uri(b: u8) -> bool {
    if b.is_ascii_uppercase() || b.is_ascii_lowercase() || b.is_ascii_digit() {
        return false;
    }
    !matches!(
        b,
        b';' | b'/'
            | b'?'
            | b':'
            | b'@'
            | b'&'
            | b'='
            | b'+'
            | b'$'
            | b','
            | b'#'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')'
    )
}

fn get_byte_order_mark_length(text: &[u8]) -> usize {
    if !text.is_empty() {
        let ch0 = text[0];
        if ch0 == 0xfe {
            if text.len() >= 2 && text[1] == 0xff {
                return 2; // utf16be
            }
            return 0;
        }
        if ch0 == 0xff {
            if text.len() >= 2 && text[1] == 0xfe {
                return 2; // utf16le
            }
            return 0;
        }
        if ch0 == 0xef {
            if text.len() >= 3 && text[1] == 0xbb && text[2] == 0xbf {
                return 3; // utf8
            }
            return 0;
        }
    }
    0
}

pub fn remove_byte_order_mark(text: &str) -> &str {
    let length = get_byte_order_mark_length(text.as_bytes());
    if length > 0 {
        return &text[length..];
    }
    text
}

pub fn add_utf8_byte_order_mark(text: &str) -> String {
    if get_byte_order_mark_length(text.as_bytes()) == 0 {
        return format!("\u{FEFF}{text}");
    }
    text.to_string()
}

pub fn strip_quotes(name: &str) -> &str {
    if name.len() < 2 {
        return name;
    }
    let (first_char, _) = decode_rune(name.as_bytes());
    let (last_char, _) = decode_last_rune(name.as_bytes());
    if first_char == last_char
        && (first_char == '\'' as Rune || first_char == '"' as Rune || first_char == '`' as Rune)
    {
        return &name[1..name.len() - 1];
    }
    name
}

pub fn unquote_string(str: &str) -> String {
    // strconv.Unquote is insufficient as that only handles a single character inside single quotes, as those are character literals in go
    let inner = strip_quotes(str);
    // In strada we do str.replace(/\\./g, s => s.substring(1)) - which is to say, replace all backslash-something with just something
    // That's replicated here faithfully, but it seems wrong! This should probably be an actual unquote operation?
    // (Go's regexp `.` matches any rune except '\n'.)
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    let mut last = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
            out.push_str(&inner[last..i]);
            let (_, size) = decode_rune(&bytes[i + 1..]);
            out.push_str(&inner[i + 1..i + 1 + size]);
            i += 1 + size;
            last = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&inner[last..]);
    out
}

pub fn truncate_by_runes(str: &str, max_length: usize) -> &str {
    if str.len() < max_length {
        return str;
    }
    if max_length == 0 {
        return "";
    }
    if let Some((i, _)) = str.char_indices().nth(max_length) {
        return &str[..i];
    }
    str
}

// SurrogateLowStart is the boundary between the high and low halves of the
// UTF-16 surrogate range. unicode/utf16 only exposes IsSurrogate for the
// whole range, so this split point is defined here to distinguish the two.
const SURROGATE_LOW_START: Rune = 0xDC00;

pub fn is_high_surrogate(ch: Rune) -> bool {
    is_surrogate(ch) && ch < SURROGATE_LOW_START
}

pub fn is_low_surrogate(ch: Rune) -> bool {
    is_surrogate(ch) && ch >= SURROGATE_LOW_START
}

pub fn is_surrogate(ch: Rune) -> bool {
    (0xD800..0xE000).contains(&ch)
}

pub fn surrogate_pair_to_code_point(r1: Rune, r2: Rune) -> Rune {
    if (0xD800..0xDC00).contains(&r1) && (0xDC00..0xE000).contains(&r2) {
        return (((r1 - 0xD800) << 10) | (r2 - 0xDC00)) + 0x10000;
    }
    0xFFFD
}

pub fn code_point_to_surrogate_pair(r: Rune) -> (Rune, Rune) {
    if !(0x0001_0000..=0x0010_FFFF).contains(&r) {
        return (0xFFFD, 0xFFFD);
    }
    let r = r - 0x10000;
    (0xD800 + ((r >> 10) & 0x3FF), 0xDC00 + (r & 0x3FF))
}

/// Go `text[start:end]`, where a bound may fall inside a character. Go keeps the bytes left of that character and
/// decodes each as `RuneError`; a Rust `str` cannot hold them, so each becomes U+FFFD.
#[inline]
pub fn slice_go_text(text: &str, start: usize, end: usize) -> Cow<'_, str> {
    match text.get(start..end) {
        Some(slice) => Cow::Borrowed(slice),
        None => Cow::Owned(slice_inside_character(&text.as_bytes()[start..end])),
    }
}

/// `slice_go_text` for text that lives as long as the arena. The hot callers (every token's text) get one branch to a
/// cold function, without the `String` and its drop.
#[inline]
pub fn slice_go_text_static<'db>(
    db: &'db crate::arena::GraphArena<impl Sized>,
    text: &'db str,
    start: usize,
    end: usize,
) -> &'db str {
    match text.get(start..end) {
        Some(slice) => slice,
        None => alloc_slice_inside_character(db, text, start, end),
    }
}

#[cold]
#[inline(never)]
fn alloc_slice_inside_character<'db>(
    db: &'db crate::arena::GraphArena<impl Sized>,
    text: &str,
    start: usize,
    end: usize,
) -> &'db str {
    crate::alloc_str(db, &slice_inside_character(&text.as_bytes()[start..end]))
}

#[cold]
#[inline(never)]
fn slice_inside_character(mut bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len());
    while !bytes.is_empty() {
        let (ch, size) = decode_rune(bytes);
        push_rune(&mut s, ch);
        bytes = &bytes[size..];
    }
    s
}

// Cooked JavaScript strings must distinguish all UTF-16 code units, including
// lone surrogates. Go uses WTF-8 for those, but its bytes cannot inhabit Rust
// str. Reserve the 32 BMP noncharacters U+FDD0..FDEF in cooked text only.
// Encode a surrogate or a literal reserved character as three noncharacters:
// one lead and two hex digits from disjoint ranges. A substring search cannot
// start inside an escape, even when template types concatenate arbitrary values.
const LEAD: Rune = 0xFDD0;
const DIGIT: Rune = 0xFDE0;
const LAST: Rune = 0xFDEF;
const LITERAL: Rune = 0x800;
const ESCAPE_BYTES: usize = 9;

fn push_js_string_rune(s: &mut String, ch: Rune) {
    let code = match ch {
        0xD800..=0xDFFF => ch - 0xD800,
        LEAD..=LAST => LITERAL + ch - LEAD,
        _ => return push_rune(s, ch),
    };
    push_rune(s, LEAD + (code >> 8));
    push_rune(s, DIGIT + ((code >> 4) & 15));
    push_rune(s, DIGIT + (code & 15));
}

/// Encode one JavaScript code point, preserving unpaired UTF-16 surrogates.
pub fn encode_js_string_rune(ch: Rune) -> String {
    let mut s = String::new();
    push_js_string_rune(&mut s, ch);
    s
}

// U+FDD0..U+FDEF all start with EF B7 in UTF-8.
fn has_reserved_char(s: &str) -> bool {
    let bytes = s.as_bytes();
    memchr::memchr_iter(0xEF, bytes)
        .any(|i| matches!(bytes.get(i + 1..i + 3), Some([0xB7, 0x90..=0xAF])))
}

/// Convert literal source characters to cooked JS text. Ordinary slices stay borrowed.
pub fn encode_js_string(text: &str) -> Cow<'_, str> {
    if !has_reserved_char(text) {
        return Cow::Borrowed(text);
    }
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        push_js_string_rune(&mut result, c as Rune);
    }
    Cow::Owned(result)
}

/// Return the next JS code point and the byte count to advance in the cooked string.
/// Values in U+D800..DFFF represent a single unpaired UTF-16 code unit.
pub fn decode_js_string_rune(s: &str) -> (Rune, usize) {
    decode_js_string_rune_bytes(s.as_bytes())
}

pub fn decode_js_string_rune_bytes(s: &[u8]) -> (Rune, usize) {
    let (lead, size) = decode_rune(s);
    if (LEAD..=LEAD + 8).contains(&lead) && s.len() >= ESCAPE_BYTES {
        let (hi, _) = decode_rune(&s[3..]);
        let (lo, _) = decode_rune(&s[6..]);
        if (DIGIT..=LAST).contains(&hi) && (DIGIT..=LAST).contains(&lo) {
            let code = ((lead - LEAD) << 8) | ((hi - DIGIT) << 4) | (lo - DIGIT);
            if code < LITERAL {
                return (0xD800 + code, ESCAPE_BYTES);
            }
            if code <= LITERAL + LAST - LEAD {
                return (LEAD + code - LITERAL, ESCAPE_BYTES);
            }
        }
    }
    (lead, size)
}

/// Count bytes as Go does when enforcing a size limit on a JS value.
pub fn js_string_wire_len(s: &str) -> usize {
    if s.len() < ESCAPE_BYTES || !has_reserved_char(s) {
        return s.len();
    }
    let mut len = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let (_, size) = decode_js_string_rune(rest);
        len += if size == ESCAPE_BYTES { 3 } else { size };
        rest = &rest[size..];
    }
    len
}

/// Go string bytes for a cooked JS value. The result can be WTF-8 and must remain bytes.
pub fn js_string_as_wtf8(s: &str) -> Cow<'_, [u8]> {
    if s.len() < ESCAPE_BYTES || !has_reserved_char(s) {
        return Cow::Borrowed(s.as_bytes());
    }
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let (r, size) = decode_js_string_rune(rest);
        if is_surrogate(r) {
            out.extend_from_slice(&[0xED, 0x80 | ((r >> 6) & 63) as u8, 0x80 | (r & 63) as u8]);
        } else if size == ESCAPE_BYTES {
            out.extend_from_slice(char::from_u32(r).unwrap().encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            out.extend_from_slice(&rest.as_bytes()[..size]);
        }
        rest = &rest[size..];
    }
    Cow::Owned(out)
}

/// Decode a Go string. Reject malformed bytes other than complete WTF-8 surrogate encodings.
pub fn js_string_from_wtf8(mut bytes: &[u8]) -> Option<Cow<'_, str>> {
    let mut out = String::new();
    loop {
        match crate::utf8::compat::from_utf8(bytes) {
            Ok(tail) => {
                if out.is_empty() {
                    return Some(encode_js_string(tail));
                }
                out.push_str(&encode_js_string(tail));
                return Some(Cow::Owned(out));
            }
            Err(e) => {
                let (valid, rest) = bytes.split_at(e.valid_up_to());
                let &[0xED, hi @ 0xA0..=0xBF, lo @ 0x80..=0xBF, ref tail @ ..] = rest else {
                    return None;
                };
                out.push_str(&encode_js_string(std::str::from_utf8(valid).ok()?));
                let r = 0xD000 | (Rune::from(hi & 63) << 6) | Rune::from(lo & 63);
                push_js_string_rune(&mut out, r);
                bytes = tail;
            }
        }
    }
}

/// Go's encoding/json replaces each invalid byte individually, unlike diagnostics.
pub fn js_string_for_json(value: &str) -> Cow<'_, str> {
    match js_string_as_wtf8(value) {
        Cow::Borrowed(_) => Cow::Borrowed(value),
        Cow::Owned(bytes) => Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()),
    }
}

/// Go diagnostics.Format calls strings.ToValidUTF8 once per argument. A run
/// of adjacent unpaired surrogates produces just one replacement character.
pub fn js_string_for_display(s: &str) -> Cow<'_, str> {
    match js_string_as_wtf8(s) {
        Cow::Borrowed(_) => Cow::Borrowed(s),
        Cow::Owned(bytes) => Cow::Owned(crate::gocompat::to_valid_utf8(&bytes)),
    }
}

// CombineSurrogatePairs canonicalizes a JS-string value produced by concatenation.
// Separately scanned values can contribute one half of a pair each.
pub fn combine_surrogate_pairs(s: &str) -> Cow<'_, str> {
    if !has_reserved_char(s) {
        return Cow::Borrowed(s);
    }
    let mut b = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let (r, size) = decode_js_string_rune(rest);
        if is_high_surrogate(r) {
            let (low, low_size) = decode_js_string_rune(&rest[size..]);
            if is_low_surrogate(low) {
                push_rune(&mut b, surrogate_pair_to_code_point(r, low));
                rest = &rest[size + low_size..];
                continue;
            }
        }
        b.push_str(&rest[..size]);
        rest = &rest[size..];
    }
    Cow::Owned(b)
}
