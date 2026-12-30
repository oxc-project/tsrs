//! Windows half of the IPC pipe transport (`tsc/internal/ipc/transport_windows.go`).

use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::ManuallyDrop;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use win_authorization_sys::{SecurityAttributes, SecurityCaptureError, SecurityDescriptor};
use win_pipes_sys::{
    NamedPipeOptions, PipeMode, PipeOpenMode, SynchronousPipe, connect_named_pipe,
    disconnect_named_pipe,
};
use win_security_identifier::{GetCurrentSid, SecurityIdentifier};
use winwrap::{
    handle::{Handle, PipeHandle},
    um::ioapiset::cancel_io_ex,
};

/// A protected DACL with exactly one access-control entry for the
/// current process user. No inherited grant can expose the API pipe.
pub fn private_security_descriptor() -> io::Result<SecurityDescriptor> {
    let sid = SecurityIdentifier::get_current_user_sid().map_err(io::Error::other)?;
    let sddl = format!("D:P(A;;GA;;;{sid})");
    SecurityDescriptor::from_sddl(&sddl.as_str().into()).map_err(SecurityCaptureError::into_source)
}

/// A listener owns its first pipe instance from bind until the single accept. This makes the
/// name available before the client tries to connect, matching the Go listener contract.
pub struct PipeListener {
    path: PathBuf,
    pub pipe: Mutex<Option<SynchronousPipe>>,
}

impl PipeListener {
    pub fn bind_private(name: &str) -> io::Result<Self> {
        Self::bind(Path::new(&format!(r"\\.\pipe\{name}")))
    }

    pub fn bind(path: &Path) -> io::Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pipe path"));
        }
        let security = SecurityAttributes::new(Some(private_security_descriptor()?), false);
        let options = NamedPipeOptions {
            open_mode: PipeOpenMode::ACCESS_DUPLEX | PipeOpenMode::FIRST_PIPE_INSTANCE,
            pipe_mode: PipeMode::TYPE_BYTE
                | PipeMode::READMODE_BYTE
                | PipeMode::WAIT
                | PipeMode::REJECT_REMOTE_CLIENTS,
            max_instances: 1,
            out_buffer_size: 64 * 1024,
            in_buffer_size: 64 * 1024,
            default_timeout_ms: 0,
        };
        let pipe = SynchronousPipe::create(path, &options, Some(&security))?;
        Ok(Self { path: path.to_path_buf(), pipe: Mutex::new(Some(pipe)) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn accept(&self) -> io::Result<super::Stream> {
        let pipe = self
            .pipe
            .lock()
            .map_err(|_| io::Error::other("pipe listener poisoned"))?
            .take()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "pipe listener already accepted")
            })?;
        // Connect also succeeds if the client connected between bind and accept.
        connect_named_pipe(&pipe)?;
        let shared = Arc::new(File::from(pipe.into_owned()));
        let closer = Arc::clone(&shared);
        Ok(super::Stream {
            reader: Box::new(SharedPipe(Arc::clone(&shared))),
            writer: Box::new(SharedPipe(shared)),
            closer: Some(Box::new(move || {
                // Cancel pending I/O on the original file object before disconnecting.
                // The File owns the handle throughout. The temporary view must never
                // close it, even if cancellation fails.
                let view = ManuallyDrop::new(PipeHandle::new(closer.as_raw_handle().cast()));
                let _ = cancel_io_ex(&*view, None);
                let _ = disconnect_named_pipe(closer.as_ref());
            })),
        })
    }
}

/// Arc clones retain the same Win32 handle, so shutdown can cancel an in-flight read through it.
struct SharedPipe(Arc<File>);

impl Read for SharedPipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut file = self.0.as_ref();
        file.read(buffer)
    }
}

impl Write for SharedPipe {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let mut file = self.0.as_ref();
        file.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut file = self.0.as_ref();
        file.flush()
    }
}
