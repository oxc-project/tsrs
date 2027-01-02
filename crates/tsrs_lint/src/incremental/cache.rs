//! The `.lintcache` file: what the last run reported for each file it linted.
//!
//! Files are named by their position in the build info written with it, so the two only work together:
//! [`Cache::decode`] rejects a cache that was not written with the build info it is given.

use rustc_hash::FxHashMap;
use tsrs_core::json;
use xxhash_rust::xxh3::{xxh3_64, xxh3_128};

use super::parts::PartHashes;
use crate::protocol::{self, MessageType};

/// Changes with the format of the file. What the diagnostics in it mean is covered by the build info's `tsrsVersion`.
const MAGIC: &[u8; 8] = b"tsrlint4";

/// A diagnostic frame without its file path, which depends on where the project is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Frame {
    before_path: Box<str>,
    after_path: Box<str>,
}

impl Frame {
    /// Splits the frame's payload; also returns its file path as JSON.
    pub(super) fn new(payload: &str) -> Option<(Frame, &str)> {
        let (before, path, after) = protocol::split_file_path(payload)?;
        Some((Frame { before_path: before.into(), after_path: after.into() }, path))
    }

    /// Appends the frame as the client reads it, for the file named `path`, a JSON string.
    pub(super) fn write(&self, path: &str, out: &mut Vec<u8>) {
        let length = self.before_path.len() + path.len() + self.after_path.len();
        out.extend_from_slice(&u32::try_from(length).unwrap().to_le_bytes());
        out.push(MessageType::Diagnostic as u8);
        out.extend_from_slice(self.before_path.as_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(self.after_path.as_bytes());
    }

    /// Whether a lint rule reported this, and not the type-checker.
    pub(super) fn is_rule_report(&self) -> bool {
        self.before_path.starts_with("{\"kind\":0")
    }

    /// Whether a message has the absolute path of a file, which is another one in another checkout.
    pub(super) fn has_absolute_path(&self) -> bool {
        has_absolute_path(&self.before_path) || has_absolute_path(&self.after_path)
    }

    /// Whether this is a type error about a declaration that refers to itself.
    pub(super) fn is_about_circle(&self) -> bool {
        const CODES: [&str; 17] = [
            "1062", "2303", "2310", "2313", "2456", "2502", "2506", "2577", "2589", "2615", "2716",
            "2751", "4109", "4110", "7022", "7023", "7024",
        ];
        self.has_code(&CODES)
    }

    /// Whether a message has a union or an intersection.
    pub(super) fn shows_union(&self) -> bool {
        [&self.before_path, &self.after_path].iter().any(|text| text.contains(['|', '&']))
    }

    /// Whether this is a type error about how an import resolves. Its message can name what a package has or lacks, or
    /// the nearest `package.json`, which no file of the program shows a change of, or another name of the module that is
    /// like the one it lacks.
    pub(super) fn is_resolution_error(&self) -> bool {
        const CODES: [&str; 33] = [
            "1192", "1259", "1479", "1541", "1542", "1543", "2305", "2306", "2307", "2459", "2460",
            "2497", "2498", "2594", "2595", "2596", "2597", "2598", "2613", "2614", "2616", "2617",
            "2694", "2724", "2732", "2792", "2834", "2835", "2882", "6137", "6305", "7016", "7058",
        ];
        self.has_code(&CODES)
    }

    /// Whether this is a type error with one of `codes`.
    fn has_code(&self, codes: &[&str]) -> bool {
        !self.is_rule_report()
            && self
                .before_path
                .split_once("\"id\":\"TS")
                .and_then(|(_, rest)| rest.split_once('"'))
                .is_some_and(|(code, _)| codes.contains(&code))
    }
}

/// Whether `text` has a `/name` or a `C:/name` that does not continue another name. It can also be a regular expression.
fn has_absolute_path(text: &str) -> bool {
    let is_start = |before: &str| {
        !before.ends_with(|c: char| c.is_alphanumeric() || "_-.@/:)]}*<".contains(c))
    };
    text.match_indices('/').any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + 1..]);
        let drive = before
            .strip_suffix(':')
            .and_then(|before| before.strip_suffix(|c: char| c.is_ascii_alphabetic()));
        after.starts_with(|c: char| c.is_alphanumeric() || "_-.@~".contains(c))
            && (is_start(before) || drive.is_some_and(is_start))
    })
}

/// The frames of `output`, the bytes a program's run wrote. `None` when one is not a diagnostic.
pub(super) fn split_frames(mut output: &[u8]) -> Option<Vec<&str>> {
    let mut frames = Vec::new();
    while let Some((header, rest)) = output.split_first_chunk::<5>() {
        let [length @ .., kind] = header;
        let (payload, rest) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        if *kind != MessageType::Diagnostic as u8 {
            return None;
        }
        frames.push(std::str::from_utf8(payload).ok()?);
        output = rest;
    }
    output.is_empty().then_some(frames)
}

/// What the last run that linted a file reported for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Entry {
    /// The hash of the rules it was linted with, in the order the client named them, and of their options.
    pub(super) rules: u128,
    pub(super) frames: Vec<Frame>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Cache {
    /// The hash of what the results depend on besides the files (`ProgramFacts::fingerprint`).
    pub(super) fingerprint: u128,
    /// The directory of the tsconfig, which paths inside messages can start with.
    pub(super) root: String,
    /// By position in the build info: `ProgramFacts::outside`.
    pub(super) outside: Vec<(u32, u64)>,
    /// By position in the build info: `ProgramFacts::reach`.
    pub(super) reach: Vec<(u32, Vec<u32>)>,
    /// By position in the build info: `OldState::ambient`.
    pub(super) ambient: Vec<u32>,
    /// By position in the build info: `OldState::parts`.
    pub(super) parts: Vec<(u32, PartHashes)>,
    /// By position in the build info.
    pub(super) entries: Vec<(u32, Entry)>,
    /// Optional serialized [`tsrs_incremental::statcache::StatCache`] bound to the same build info.
    pub(super) stat_cache: Vec<u8>,
}

impl Cache {
    pub(super) fn encode(&self, build_info: &str) -> Vec<u8> {
        self.encode_with_hash(xxh3_128(build_info.as_bytes()))
    }

    pub(super) fn encode_with_hash(&self, build_info_hash: u128) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(
            64 + self.outside.len() * 10 + self.entries.len() * 4 + self.stat_cache.len(),
        ));
        out.0.extend_from_slice(MAGIC);
        out.0.extend_from_slice(&[0; 8]);
        out.0.extend_from_slice(&build_info_hash.to_le_bytes());
        out.0.extend_from_slice(&self.fingerprint.to_le_bytes());
        out.text(&self.root);
        out.number(self.outside.len());
        let mut last = 0;
        for &(file, digest) in &self.outside {
            out.number((file - last) as usize);
            out.0.extend_from_slice(&digest.to_le_bytes());
            last = file;
        }
        out.number(self.reach.len());
        for (file, targets) in &self.reach {
            out.number(*file as usize);
            out.number(targets.len());
            for &target in targets {
                out.number(target as usize);
            }
        }
        out.number(self.ambient.len());
        for &file in &self.ambient {
            out.number(file as usize);
        }
        out.number(self.parts.len());
        let mut last = 0;
        for (file, parts) in &self.parts {
            out.number((file - last) as usize);
            out.number(parts.len());
            for &(name, hash) in parts {
                out.0.extend_from_slice(&name.to_le_bytes());
                out.0.extend_from_slice(&hash.to_le_bytes());
            }
            last = *file;
        }
        let mut rule_sets: Vec<u128> = Vec::new();
        let mut rule_set_ids: FxHashMap<u128, usize> = FxHashMap::default();
        for (_, entry) in &self.entries {
            rule_set_ids.entry(entry.rules).or_insert_with(|| {
                rule_sets.push(entry.rules);
                rule_sets.len() - 1
            });
        }
        out.number(rule_sets.len());
        for rules in rule_sets {
            out.0.extend_from_slice(&rules.to_le_bytes());
        }
        out.number(self.entries.len());
        let mut last = 0;
        for (file, entry) in &self.entries {
            out.number((file - last) as usize);
            out.number(rule_set_ids[&entry.rules]);
            out.number(entry.frames.len());
            for frame in &entry.frames {
                out.text(&frame.before_path);
                out.text(&frame.after_path);
            }
            last = *file;
        }
        out.number(self.stat_cache.len());
        out.0.extend_from_slice(&self.stat_cache);
        let checksum = xxh3_64(&out.0[16..]);
        out.0[8..16].copy_from_slice(&checksum.to_le_bytes());
        out.0
    }

    /// Reads a cache that was written with `build_info`, or `None` for anything else, a damaged file included.
    pub(super) fn decode(bytes: &[u8], build_info: &str) -> Option<Cache> {
        let mut input = Reader(bytes);
        if input.bytes::<8>()? != *MAGIC
            || u64::from_le_bytes(input.bytes()?) != xxh3_64(input.0)
            || u128::from_le_bytes(input.bytes()?) != xxh3_128(build_info.as_bytes())
        {
            return None;
        }
        let fingerprint = u128::from_le_bytes(input.bytes()?);
        let root = input.text()?;
        let mut last = 0;
        let mut outside = Vec::new();
        for _ in 0..input.number()? {
            last = input.next_file(last)?;
            outside.push((last, u64::from_le_bytes(input.bytes()?)));
        }
        let mut reach = Vec::new();
        for _ in 0..input.number()? {
            let file = input.next_file(0)?;
            let mut targets = Vec::new();
            for _ in 0..input.number()? {
                targets.push(input.next_file(0)?);
            }
            reach.push((file, targets));
        }
        let mut ambient = Vec::new();
        for _ in 0..input.number()? {
            ambient.push(input.next_file(0)?);
        }
        let mut last = 0;
        let mut parts = Vec::new();
        for _ in 0..input.number()? {
            last = input.next_file(last)?;
            let mut hashes = PartHashes::new();
            for _ in 0..input.number()? {
                hashes
                    .push((u32::from_le_bytes(input.bytes()?), u64::from_le_bytes(input.bytes()?)));
            }
            parts.push((last, hashes));
        }
        let mut rule_sets = Vec::new();
        for _ in 0..input.number()? {
            rule_sets.push(u128::from_le_bytes(input.bytes()?));
        }
        let mut last = 0;
        let mut entries = Vec::new();
        for _ in 0..input.number()? {
            last = input.next_file(last)?;
            let rules = *rule_sets.get(input.number()?)?;
            let mut frames = Vec::new();
            for _ in 0..input.number()? {
                frames.push(Frame {
                    before_path: input.text()?.into(),
                    after_path: input.text()?.into(),
                });
            }
            entries.push((last, Entry { rules, frames }));
        }
        let stat_len = input.number()?;
        let (stat_slice, rest) = input.0.split_at_checked(stat_len)?;
        input.0 = rest;
        let stat_cache = stat_slice.to_vec();
        input.0.is_empty().then_some(Cache {
            fingerprint,
            root,
            outside,
            reach,
            ambient,
            parts,
            entries,
            stat_cache,
        })
    }
}

/// The path of a file as a frame has it.
pub(super) fn json_path(file_name: &str) -> String {
    let mut path = String::with_capacity(file_name.len() + 2);
    json::write_compact_string(&mut path, file_name);
    path
}

struct Writer(Vec<u8>);

impl Writer {
    // LEB128.
    fn number(&mut self, mut number: usize) {
        while number >= 0x80 {
            self.0.push((number & 0x7f) as u8 | 0x80);
            number >>= 7;
        }
        self.0.push(number as u8);
    }

    fn text(&mut self, text: &str) {
        self.number(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*bytes)
    }

    fn number(&mut self) -> Option<usize> {
        let mut number = 0;
        for shift in (0..64).step_by(7) {
            let [byte] = self.bytes()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return usize::try_from(number).ok();
            }
        }
        None
    }

    /// The position of a file, stored as the distance from `last`.
    fn next_file(&mut self, last: u32) -> Option<u32> {
        last.checked_add(u32::try_from(self.number()?).ok()?)
    }

    fn text(&mut self) -> Option<String> {
        let length = self.number()?;
        let (text, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(std::str::from_utf8(text).ok()?.to_owned())
    }
}
