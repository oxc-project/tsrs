// Go reads a numeric JSX entity as an int32 (jsx.go `decodeEntity`), so one above 0x7FFFFFFF stays text. Expected text
// taken from tsgo.

use std::process::Command;

#[test]
fn entities_above_int32_stay_text() {
    let dir = std::env::temp_dir().join(format!("tsrs-jsx-entities-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("a.tsx"),
        "export const a = <a t=\"&#2147483648;\">&#4294967295;|&#x80000000;|&#2147483647;|&#65;</a>;\n",
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["a.tsx", "--ignoreConfig", "--jsx", "react", "--noCheck", "--outDir", "out"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let js = std::fs::read_to_string(dir.join("out/a.js")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        js.contains(r#"{ t: "&#2147483648;" }, "&#4294967295;|&#x80000000;|\uFFFD|A")"#),
        "{js}"
    );
}
