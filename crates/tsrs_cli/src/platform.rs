// Port of cmd/tsc/platform.go, the native variant. platform_wasip1.go is not ported: tsrs's WebAssembly build is
// its own driver (crates/tsrs_wasm), not this binary. Go's `stdioStdin` has no counterpart; the readers take
// `std::io::stdin()` directly.

use std::sync::Arc;

use tsrs_vfs::osvfs;

/// Go `getCurrentDirectory`.
pub fn get_current_directory() -> std::io::Result<String> {
    osvfs::getwd()
}

/// Go `getNpmInstall`.
pub fn get_npm_install() -> tsrs_lsp::NpmInstallFunc {
    Arc::new(|cwd: &str, args: &[String]| {
        let mut npm = std::process::Command::new("npm");
        tsrs_core::sigmask::restore_in_child(&mut npm);
        let output = npm.args(args).current_dir(cwd).stderr(std::process::Stdio::piped()).output();
        match output {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Ok(output) => Err(format!("exit status {}", output.status.code().unwrap_or(-1))),
            Err(err) => Err(err.to_string()),
        }
    })
}

/// Go `getLSPSpawn`.
pub fn get_lsp_spawn() -> tsrs_lsp::SpawnFunc {
    Arc::new(tsrs_contentmapper::spawn_process)
}
