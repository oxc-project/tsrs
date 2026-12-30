//! Windows half of the IPC pipe transport (`tsc/internal/ipc/transport_windows.go`).

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::num::NonZeroU8;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

use interprocess::os::windows::{
    named_pipe::{PipeListenerOptions, pipe_mode},
    security_descriptor::{AsSecurityDescriptor, SecurityDescriptor},
};
use widestring::U16CString;
use win_security_identifier::{GetCurrentSid, SecurityIdentifier};
use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};

/// Owns the security descriptor and its access-control list.
pub struct LocalAllocation(SecurityDescriptor);

impl LocalAllocation {
    /// Borrow the descriptor for a read-only Win32 query.
    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_sd().cast_mut()
    }
}

/// A protected DACL with exactly one access-control entry for the
/// current process user. No inherited grant can expose the API pipe.
pub fn private_security_descriptor() -> io::Result<LocalAllocation> {
    let sid = SecurityIdentifier::get_current_user_sid().map_err(io::Error::other)?;
    let sddl = U16CString::from_str(format!("D:P(A;;GA;;;{sid})")).map_err(io::Error::other)?;
    SecurityDescriptor::deserialize(&sddl).map(LocalAllocation)
}

/// A listener owns its first pipe instance from bind until the single accept. This makes the
/// name available before the client tries to connect, matching the Go listener contract.
pub struct PipeListener {
    path: PathBuf,
    pub pipe: Mutex<Option<File>>,
}

impl PipeListener {
    pub fn bind_private(name: &str) -> io::Result<Self> {
        Self::bind(Path::new(&format!(r"\\.\pipe\{name}")))
    }

    pub fn bind(path: &Path) -> io::Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pipe path"));
        }
        let wide = U16CString::from_os_str(path.as_os_str())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid pipe path"))?;
        let descriptor = private_security_descriptor()?;
        let listener = PipeListenerOptions::new()
            .path(wide.as_ucstr())
            .instance_limit(NonZeroU8::new(1))
            .accept_remote(false)
            .input_buffer_size_hint(64 * 1024)
            .output_buffer_size_hint(64 * 1024)
            .security_descriptor(Some(descriptor.0))
            .create_duplex::<pipe_mode::Bytes>()?;
        // Take the first server handle directly. The generic listener
        // creates a replacement instance on accept. This listener permits
        // only one connection for the lifetime of the server.
        let pipe = File::from(OwnedHandle::from(listener));
        Ok(Self { path: path.to_path_buf(), pipe: Mutex::new(Some(pipe)) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[expect(unsafe_code, reason = "connects and cancels blocking I/O on the owned pipe")]
    pub fn accept(&self) -> io::Result<super::Stream> {
        let pipe = self
            .pipe
            .lock()
            .map_err(|_| io::Error::other("pipe listener poisoned"))?
            .take()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "pipe listener already accepted")
            })?;
        // SAFETY: `pipe` owns a live named-pipe server instance. Null OVERLAPPED selects blocking
        // connect; ERROR_PIPE_CONNECTED means a client connected between create and accept.
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), ptr::null_mut()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                return Err(error);
            }
        }

        let shared = Arc::new(pipe);
        let closer = Arc::clone(&shared);
        Ok(super::Stream {
            reader: Box::new(SharedPipe(Arc::clone(&shared))),
            writer: Box::new(SharedPipe(shared)),
            closer: Some(Box::new(move || {
                // SAFETY: `closer` keeps the same server handle used for reads alive. Cancelling
                // pending I/O then disconnecting wakes a reader during asynchronous shutdown.
                unsafe {
                    CancelIoEx(closer.as_raw_handle(), ptr::null());
                    DisconnectNamedPipe(closer.as_raw_handle());
                }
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
