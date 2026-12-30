// fsevents_darwin_ffi.go. CoreServices delivers events on a serial GCD queue.
// Borrow the batch just for the callback. The stream keeps the queue and
// context alive through stop, invalidation and a synchronous queue drain.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::AtomicPtr;

use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFArray, CFRetained, CFString};
use objc2_core_services as fs;
use objc2_foundation::{NSString, NSStringCompareOptions};

use crate::fsevents_darwin::{FseventsWatchSnapshot, fs_events_callback};

pub const NATIVE_PATH_FOLDING: bool = true;

// fsevents_darwin_ffi.go:206. Fold only for comparisons. Compose before
// folding so decomposed and precomposed dotted capital I compare alike.
// A nil locale uses the canonical folding rules regardless of user locale.
pub(crate) fn fold_native_path(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    if s.contains('\0') {
        return String::new();
    }
    autoreleasepool(|_| {
        NSString::from_str(s)
            .precomposedStringWithCanonicalMapping()
            .stringByFoldingWithOptions_locale(NSStringCompareOptions::CaseInsensitiveSearch, None)
            .precomposedStringWithCanonicalMapping()
            .to_string()
    })
}

// fsevents_darwin_ffi.go:330. Keep the original on a failed C path conversion.
pub(crate) fn normalize_nfc(s: &str) -> String {
    if s.is_ascii() || s.contains('\0') {
        return s.to_owned();
    }
    autoreleasepool(|_| NSString::from_str(s).precomposedStringWithCanonicalMapping().to_string())
}

#[expect(unsafe_code, reason = "reads the CoreServices event sequence number")]
pub(crate) fn fs_events_get_current_event_id() -> u64 {
    // SAFETY: no arguments or preconditions.
    unsafe { fs::FSEventsGetCurrentEventId() }
}

// Only a borrow crosses into the classifier. A path, its flags and its
// event ID all belong to the same callback invocation.
pub(crate) struct FsEventsCallbackPayload<'a> {
    paths: &'a CFArray<CFString>,
    flags: &'a [u32],
    ids: &'a [u64],
}

impl FsEventsCallbackPayload<'_> {
    pub(crate) fn events(&self) -> impl Iterator<Item = (u32, u64, String)> {
        self.flags.iter().zip(self.ids).zip(self.paths.iter()).map(|((&flag, &id), path)| {
            let path: &NSString = (*path).as_ref();
            (flag, id, path.precomposedStringWithCanonicalMapping().to_string())
        })
    }
}

pub fn dispatch_test_event(cb: &StreamCallback, path: &str, flags: u32) {
    dispatch_test_events(cb, &[(path, flags)]);
}

pub struct StreamCallback {
    queue: DispatchRetained<DispatchQueue>,
    pub(crate) watches: Vec<FseventsWatchSnapshot>,
}

// A separate serial queue per stream prevents a busy stream from blocking
// another. Use the same explicit QoS as the native implementation to avoid
// starving delivery when all compiler threads are busy.
pub fn new_stream_callback(watches: &[FseventsWatchSnapshot]) -> Option<Arc<StreamCallback>> {
    let mut snapshots = Vec::new();
    snapshots.try_reserve_exact(watches.len()).ok()?;
    snapshots.extend_from_slice(watches);
    let attr =
        DispatchQueueAttr::with_qos_class(DispatchQueueAttr::SERIAL, DispatchQoS::UserInitiated, 0);
    let queue = DispatchQueue::new("typescript.fswatch.fsevents.stream", Some(&attr));
    Some(Arc::new(StreamCallback { queue, watches: snapshots }))
}

/// # Safety
/// `CoreServices` must supply the context passed to `FSEventStreamCreate`, a
/// `CFArray` of `CFString` objects and two matching arrays valid until this returns.
#[expect(unsafe_code, reason = "borrows the CoreServices batch for synchronous delivery")]
unsafe extern "C-unwind" fn fs_events_callback_c(
    _stream: fs::ConstFSEventStreamRef,
    info: *mut c_void,
    num_events: usize,
    paths: NonNull<c_void>,
    flags: NonNull<u32>,
    ids: NonNull<u64>,
) {
    if num_events == 0 {
        return;
    }
    // SAFETY: setup or the stream retains the Arc until delivery stops and
    // the queue drains. UseCFTypes requests a CFArray of CFStrings. Flags
    // and IDs are parallel arrays containing num_events entries each.
    let (cb, payload) = unsafe {
        (
            &*info.cast::<StreamCallback>(),
            FsEventsCallbackPayload {
                paths: paths.cast::<CFArray<CFString>>().as_ref(),
                flags: std::slice::from_raw_parts(flags.as_ptr(), num_events),
                ids: std::slice::from_raw_parts(ids.as_ptr(), num_events),
            },
        )
    };
    // A panic must not unwind into CoreServices.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        autoreleasepool(|_| fs_events_callback(cb, &payload));
    }));
}

// A started stream may be stopped on any thread. Only its unique
// destructor can access the native handle after construction.
pub struct FsEventStream {
    stream: AtomicPtr<c_void>,
    callback: Arc<StreamCallback>,
}

impl FsEventStream {
    pub fn callback(&self) -> &Arc<StreamCallback> {
        &self.callback
    }
}

#[derive(Clone, Copy)]
pub enum StreamStartError {
    CFStringCreateNull,
    CFArrayCreateNull,
    StreamCreateNull,
    StreamStartFailed,
}

fn path_array<'a>(
    paths: impl ExactSizeIterator<Item = &'a str>,
) -> Result<CFRetained<CFArray<CFString>>, StreamStartError> {
    let mut strings = Vec::new();
    strings.try_reserve_exact(paths.len()).map_err(|_| StreamStartError::CFArrayCreateNull)?;
    for path in paths {
        if path.contains('\0') {
            return Err(StreamStartError::CFStringCreateNull);
        }
        strings.push(CFString::from_str(path));
    }
    Ok(CFArray::from_retained_objects(&strings))
}

// fsevents_darwin.go startStream. Setup owns the callback until the handoff succeeds.
#[expect(unsafe_code, reason = "starts a CoreServices stream bound to a live callback and queue")]
pub(crate) fn create_and_start_stream(
    paths: &[String],
    cb: Arc<StreamCallback>,
) -> Result<FsEventStream, StreamStartError> {
    let paths_to_watch = path_array(paths.iter().map(String::as_str))?;
    let mut ctx = fs::FSEventStreamContext {
        version: 0,
        info: Arc::as_ptr(&cb).cast_mut().cast(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    // SAFETY: CoreServices copies ctx and receives a CFArray of CFStrings.
    // The Arc owns the immutable callback and queue until the stream is
    // invalidated and its outstanding work drained, including on failure.
    let stream = unsafe {
        fs::FSEventStreamCreate(
            None,
            Some(fs_events_callback_c),
            &raw mut ctx,
            (*paths_to_watch).as_ref(),
            fs::kFSEventStreamEventIdSinceNow,
            0.001,
            fs::kFSEventStreamCreateFlagUseCFTypes | fs::kFSEventStreamCreateFlagFileEvents,
        )
    };
    if stream.is_null() {
        return Err(StreamStartError::StreamCreateNull);
    }
    // SAFETY: this is a freshly created stream and the queue is live.
    unsafe {
        fs::FSEventStreamSetDispatchQueue(stream, Some(&cb.queue));
        if !fs::FSEventStreamStart(stream) {
            fs::FSEventStreamInvalidate(stream);
            cb.queue.exec_sync(|| {});
            fs::FSEventStreamRelease(stream);
            return Err(StreamStartError::StreamStartFailed);
        }
        fs::FSEventStreamFlushSync(stream);
    }
    Ok(FsEventStream { stream: AtomicPtr::new(stream.cast()), callback: cb })
}

impl Drop for FsEventStream {
    #[expect(unsafe_code, reason = "stops and releases the owned CoreServices stream")]
    fn drop(&mut self) {
        let stream: fs::FSEventStreamRef = self.stream.get_mut().cast();
        // SAFETY: the stream was started and has a single owner. Stop
        // delivery, drain pending callbacks, then release the stream.
        unsafe {
            fs::FSEventStreamStop(stream);
            fs::FSEventStreamInvalidate(stream);
            self.callback.queue.exec_sync(|| {});
            fs::FSEventStreamRelease(stream);
        }
    }
}

pub fn dispatch_test_events(cb: &StreamCallback, events: &[(&str, u32)]) {
    let paths = path_array(events.iter().map(|&(path, _)| path))
        .unwrap_or_else(|_| panic!("invalid event paths"));
    let flags: Vec<_> = events.iter().map(|(_, flags)| *flags).collect();
    let ids: Vec<_> = (1..=events.len() as u64).collect();
    let payload = FsEventsCallbackPayload { paths: &paths, flags: &flags, ids: &ids };
    autoreleasepool(|_| fs_events_callback(cb, &payload));
}
