// Port of cmd/tsc/platform.go, the native variant. platform_wasip1.go is not ported: tsrs's WebAssembly build is
// its own driver (crates/tsrs_wasm), not this binary. Go's `stdioStdin` has no counterpart; the readers take
// `std::io::stdin()` directly.

use std::sync::Arc;

use tsrs_core::context::{CancelFunc, Context};
use tsrs_vfs::osvfs;

/// Go `getCurrentDirectory`.
pub fn get_current_directory() -> std::io::Result<String> {
    osvfs::getwd()
}

/// Go `notifyContext` (`signal.NotifyContext(parent, os.Interrupt, syscall.SIGTERM)`): main started catching the
/// signals (`signals::notify_interrupts`).
pub fn notify_context(parent: &Context) -> (Context, CancelFunc) {
    let (ctx, stop) = parent.with_cancel();
    let on_signal = stop.clone();
    crate::signals::on_interrupt(move || on_signal.call());
    (ctx, stop)
}

/// Go `getNpmInstall`.
pub fn get_npm_install() -> tsrs_lsp::NpmInstallFunc {
    Arc::new(|cwd: &str, args: &[String]| {
        let output = std::process::Command::new("npm")
            .args(args)
            .current_dir(cwd)
            .stderr(std::process::Stdio::piped())
            .output();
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
