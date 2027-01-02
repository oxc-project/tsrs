// Go parses `--locale` with golang.org/x/text/language.Parse, which accepts the grandfathered BCP 47 tags
// (`i-klingon`, `en-GB-oed`, ...) and `root` before its normal grammar, after lowercasing and replacing `_` with `-`.
// tsrs rejected tags whose grammar only the grandfathered table accepts. Expected behavior is from tsgo built from the
// pinned ts-ref commit.

use std::process::Command;

const GRANDFATHERED_TAGS: [&str; 31] = [
    "art-lojban",
    "i-ami",
    "i-bnn",
    "i-hak",
    "i-klingon",
    "i-lux",
    "i-navajo",
    "i-pwn",
    "i-tao",
    "i-tay",
    "i-tsu",
    "no-bok",
    "no-nyn",
    "sgn-BE-FR",
    "sgn-BE-NL",
    "sgn-CH-DE",
    "zh-guoyu",
    "zh-hakka",
    "zh-min-nan",
    "zh-xiang",
    "cel-gaulish",
    "en-GB-oed",
    "i-default",
    "i-enochian",
    "i-mingo",
    "zh-min",
    "root",
    "en-US-POSIX",
    "I-KLINGON",
    "en_gb_OED",
    "EN_us_POSIX",
];

fn tsrs(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tsrs")).args(args).output().unwrap()
}

#[test]
fn accepts_grandfathered_locale_tags() {
    for tag in GRANDFATHERED_TAGS {
        let out = tsrs(&["--locale", tag, "--version"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(0),
            "--locale {tag}: stdout={stdout:?}, stderr={stderr:?}"
        );
        assert!(stdout.starts_with("Version "), "--locale {tag}: {stdout:?}");
        assert!(stderr.is_empty(), "--locale {tag}: {stderr:?}");
    }
}

#[test]
fn rejects_invalid_locale_tag() {
    let out = tsrs(&["--locale", "en--US", "--version"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "error TS6048: Locale must be an IETF BCP 47 language tag. Examples: 'en', 'ja-jp'.\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}
