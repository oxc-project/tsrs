// Port of tsc/internal/nativepath/realpath_windows_test.go. TestHasReservedPathComponentAllocs is not ported: Rust
// has no counterpart of testing.AllocsPerRun, and has_reserved_path_component only slices its argument.

use crate::osvfs::os_test::temp_dir;
use tsrs_vfs::osvfs::os::{has_reserved_path_component, native_realpath};

// Go's t.Cleanup(func() { _ = os.RemoveAll(extendedDir) }).
struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// realpath_windows_test.go:11
#[test]
fn test_realpath_reserved_device_name() {
    let tmp = temp_dir();
    let dir = format!(r"{tmp}\con");
    let file = format!(r"{dir}\foo.d.ts");
    let extended_dir = format!(r"\\?\{dir}");

    std::fs::create_dir(&extended_dir).unwrap();
    let _cleanup = Cleanup(extended_dir);
    std::fs::write(format!(r"\\?\{file}"), "").unwrap();

    let resolved_temp_dir = native_realpath(&tmp).unwrap();
    let resolved_dir = format!(r"{resolved_temp_dir}\con");

    for (path, want) in [(dir, resolved_dir.clone()), (file, format!(r"{resolved_dir}\foo.d.ts"))] {
        let got = native_realpath(&path).unwrap();
        assert_eq!(got, want);
    }
}

// realpath_windows_test.go:40
#[test]
fn test_has_reserved_path_component() {
    for (path, want) in [
        (r"C:\src\con\foo.d.ts", true),
        (r"C:\src\CON\foo.d.ts", true),
        (r"C:\src\com1\foo.d.ts", true),
        ("C:\\src\\LPT\u{b2}\\foo.d.ts", true),
        (r"C:\src\conout$\foo.d.ts", true),
        (r"C:\src\content\foo.d.ts", false),
        (r"C:\src\com10\foo.d.ts", false),
    ] {
        assert_eq!(has_reserved_path_component(path), want, "{path}");
    }
}
