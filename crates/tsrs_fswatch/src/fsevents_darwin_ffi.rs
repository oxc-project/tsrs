// fsevents_darwin_ffi.go. The SDK owns the native stream, paths and callback.
use cardinal_sdk::{EventStream, FsEvent};
use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr};
use objc2::rc::autoreleasepool;
use objc2_foundation::{NSString, NSStringCompareOptions};
use std::sync::{Arc, Mutex, Weak, mpsc};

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

pub(crate) use cardinal_sdk::current_event_id as fs_events_get_current_event_id;

pub struct StreamCallback {
    pub(crate) watches: Vec<FseventsWatchSnapshot>,
}

pub fn new_stream_callback(watches: &[FseventsWatchSnapshot]) -> Option<Arc<StreamCallback>> {
    let mut snapshots = Vec::new();
    snapshots.try_reserve_exact(watches.len()).ok()?;
    snapshots.extend_from_slice(watches);
    Some(Arc::new(StreamCallback { watches: snapshots }))
}

pub fn dispatch_test_event(cb: &StreamCallback, path: &str, flags: u32) {
    dispatch_test_events(cb, &[(path, flags)]);
}

pub fn dispatch_test_events(cb: &StreamCallback, events: &[(&str, u32)]) {
    fs_events_callback(
        cb,
        events
            .iter()
            .enumerate()
            .map(|(i, &(path, flag))| (flag, i as u64 + 1, normalize_nfc(path))),
    );
}

#[derive(Clone, Copy)]
pub enum StreamStartError {
    CFStringCreateNull,
    CFArrayCreateNull,
    StreamCreateNull,
    StreamStartFailed,
}

// The running native token is thread-affine. Keep all tokens on one
// owner thread, independent of the serial queues that deliver events.
// The last stream dropping its sender also ends the owner's receive loop.
enum Request {
    Start {
        paths: Vec<String>,
        since: u64,
        deliver: Box<dyn FnMut(Vec<FsEvent>) + Send>,
        answer: mpsc::SyncSender<Option<usize>>,
    },
    Stop(usize, mpsc::SyncSender<()>),
}

fn run_owner(receiver: mpsc::Receiver<Request>) {
    let mut streams = rustc_hash::FxHashMap::default();
    for (key, command) in receiver.into_iter().enumerate() {
        match command {
            Request::Start { paths, since, deliver, answer } => {
                let paths: Vec<_> = paths.iter().map(String::as_str).collect();
                let stream = EventStream::new(&paths, since, 0.001, deliver);
                if let Some(running) = stream.spawn() {
                    streams.insert(key, running);
                    if answer.send(Some(key)).is_err() {
                        streams.remove(&key);
                    }
                } else {
                    let _ = answer.send(None);
                }
            }
            Request::Stop(id, done) => {
                drop(streams.remove(&id).expect("a running stream has one owner"));
                let _ = done.send(());
            }
        }
    }
}

fn owner() -> Result<Arc<mpsc::Sender<Request>>, StreamStartError> {
    static OWNER: Mutex<Weak<mpsc::Sender<Request>>> = Mutex::new(Weak::new());
    let mut weak = OWNER.lock().unwrap();
    if let Some(current) = weak.upgrade() {
        return Ok(current);
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("tsrs-fsevents".into())
        .spawn(move || run_owner(rx))
        .map_err(|_| StreamStartError::StreamStartFailed)?;
    let current = Arc::new(tx);
    *weak = Arc::downgrade(&current);
    Ok(current)
}

pub struct FsEventStream {
    owner: Arc<mpsc::Sender<Request>>,
    key: usize,
    callback: Arc<StreamCallback>,
    delivery: Arc<Mutex<Option<Arc<StreamCallback>>>>,
}

impl FsEventStream {
    pub fn callback(&self) -> &Arc<StreamCallback> {
        &self.callback
    }
}

pub(crate) fn create_and_start_stream(
    paths: &[String],
    cb: Arc<StreamCallback>,
) -> Result<FsEventStream, StreamStartError> {
    if paths.is_empty() {
        return Err(StreamStartError::StreamCreateNull);
    }
    if paths.iter().any(|path| path.contains('\0')) {
        return Err(StreamStartError::CFStringCreateNull);
    }
    let mut roots = Vec::new();
    roots.try_reserve_exact(paths.len()).map_err(|_| StreamStartError::CFArrayCreateNull)?;
    roots.extend_from_slice(paths);

    // Capture the sequence before handing off startup. The stream replays
    // changes in the gap and the subscription cutoff filters earlier events.
    let since = fs_events_get_current_event_id();
    let owner = owner()?;
    let delivery = Arc::new(Mutex::new(Some(Arc::clone(&cb))));
    let target = Arc::clone(&delivery);
    let attr =
        DispatchQueueAttr::with_qos_class(DispatchQueueAttr::SERIAL, DispatchQoS::UserInitiated, 0);
    let queue = DispatchQueue::new("typescript.fswatch.fsevents.stream", Some(&attr));
    let deliver = Box::new(move |batch: Vec<FsEvent>| {
        // Move each owned batch off the native callback queue immediately.
        let target = Arc::clone(&target);
        queue.exec_async(move || {
            let guard = target.lock().unwrap();
            if let Some(callback) = guard.as_ref() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    autoreleasepool(|_| {
                        fs_events_callback(
                            callback,
                            batch.into_iter().map(|event| {
                                let path = match event.path.into_os_string().into_string() {
                                    Ok(path) if path.is_ascii() => path,
                                    Ok(path) => normalize_nfc(&path),
                                    Err(bytes) => normalize_nfc(&bytes.to_string_lossy()),
                                };
                                (event.flag.bits(), event.id, path)
                            }),
                        );
                    });
                }));
            }
        });
    });
    let (answer, result) = mpsc::sync_channel(0);
    owner
        .send(Request::Start { paths: roots, since, deliver, answer })
        .map_err(|_| StreamStartError::StreamStartFailed)?;
    let key = result.recv().ok().flatten().ok_or(StreamStartError::StreamStartFailed)?;
    Ok(FsEventStream { owner, key, callback: cb, delivery })
}

impl Drop for FsEventStream {
    fn drop(&mut self) {
        // Wait out an in-flight classifier and disconnect any queued batches.
        // CoreServices may release its closure after this owner returns.
        self.delivery.lock().unwrap().take();
        let (done, stopped) = mpsc::sync_channel(0);
        if self.owner.send(Request::Stop(self.key, done)).is_ok() {
            let _ = stopped.recv();
        }
    }
}
