// testdata/slow-checks/shared-interface-base-types is upstream's sharedInterfaceBaseTypes.ts (microsoft/TypeScript#64737)
// without its test directives: diamond chains 40 levels deep through interfaces and through intersections, then three
// real base-type cycles. Without the visited set in `has_base_type`, the circularity check walks all 2^40 paths to
// the root and never finishes (28 levels took 48 s in a release build). Go compilers before that upstream fix cannot
// finish it either, so testdata/regressions/shared-interface-base-types checks the output against Go at 22 levels, and
// this test checks that the full file finishes. Its expected output is upstream's baseline for the file
// (sharedInterfaceBaseTypes.errors.txt at 6f5304d8936229bfdb4fcddfa41cff400fb741ee).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn shared_interface_base_types_finish_at_40_levels() {
    let case = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/slow-checks/shared-interface-base-types");
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["-p", ".", "--pretty", "false", "--singleThreaded"])
        .current_dir(&case)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run tsrs");
    // A release build takes 0.14 s; the exponential search would run for hours, so fail instead of hanging.
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("checking 40 levels of shared base types did not finish in 60 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
        concat!(
            "a.ts(304,11): error TS2310: Type 'Cycle1' recursively references itself as a base type.\n",
            "a.ts(305,11): error TS2310: Type 'Cycle2' recursively references itself as a base type.\n",
            "a.ts(306,11): error TS2310: Type 'Self' recursively references itself as a base type.\n",
        )
    );
}
