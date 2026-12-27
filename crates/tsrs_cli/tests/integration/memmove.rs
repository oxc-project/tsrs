// The aarch64 musl binary replaces musl's `memmove` (src/memmove.rs), so a wrong copy corrupts anything the compiler
// moves within a buffer.

use tsrs_cli::memmove::memmove;

#[test]
fn copies_between_overlapping_and_separate_ranges() {
    let before: Vec<u8> = (0..=255).collect();
    for n in 0..=100 {
        for from in 0..40 {
            // Past 140 the ranges are apart.
            for to in (0..80).chain([140, 156]) {
                let mut expected = before.clone();
                expected[to..to + n].copy_from_slice(&before[from..from + n]);
                let mut buffer = before.clone();
                let start = buffer.as_mut_ptr();
                // SAFETY: both ranges end inside the 256-byte buffer.
                let returned = unsafe { memmove(start.add(to).cast(), start.add(from).cast(), n) };
                assert_eq!(returned.addr(), start.addr() + to);
                assert!(buffer == expected, "{n} bytes from {from} to {to}");
            }
        }
    }
}
