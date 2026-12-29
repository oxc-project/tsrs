use tsrs_vfs::internal::internal::{decode_bytes, valid_path};

#[test]
fn decode_reuses_utf8_storage_and_replaces_invalid_sequences() {
    for text in ["a/δ/🦀.ts", "\u{feff}const x = '🌷'"] {
        let bytes = text.as_bytes().to_vec();
        let buffer = bytes.as_ptr();
        let decoded = decode_bytes(bytes);
        assert_eq!(decoded, text.trim_start_matches('\u{feff}'));
        assert_eq!(decoded.as_ptr(), buffer);
    }
    for bytes in [b"\xc0\xaf".as_slice(), b"a\xed\xa0\x80z", b"a\xf0\x9f\xa6"] {
        assert_eq!(decode_bytes(bytes.to_vec()), String::from_utf8_lossy(bytes));
        let mut bom = vec![0xef, 0xbb, 0xbf];
        bom.extend_from_slice(bytes);
        assert_eq!(decode_bytes(bom), String::from_utf8_lossy(bytes));
    }
    assert_eq!(decode_bytes(vec![0xfe, 0xff, 0x03, 0xb4]), "δ");
    assert_eq!(decode_bytes(vec![0xff, 0xfe, 0xb4, 0x03]), "δ");
}

#[test]
fn valid_path_matches_element_split() {
    // Every name of up to 9 bytes over '/', '.', 'a', against fs.ValidPath's element loop.
    fn by_elements(name: &str) -> bool {
        name == "." || name.split('/').all(|elem| !elem.is_empty() && elem != "." && elem != "..")
    }
    let alphabet = *b"/.a";
    let mut bytes = Vec::new();
    for len in 0..=9 {
        for mut code in 0..3usize.pow(len) {
            bytes.clear();
            bytes.extend(
                std::iter::repeat_with(|| {
                    let byte = alphabet[code % 3];
                    code /= 3;
                    byte
                })
                .take(len as usize),
            );
            let name = std::str::from_utf8(&bytes).unwrap();
            assert_eq!(valid_path(name), by_elements(name), "{name}");
        }
    }
}
