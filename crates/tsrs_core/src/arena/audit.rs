//! Observe only the allocations of a particular file, even when the parser,
//! binder and other programs share an allocator. Nothing is registered until
//! binding completes. Records of a checker using the same graph stay private.
#![forbid(unsafe_code)]

#[cfg(any(debug_assertions, feature = "checked-cells"))]
use super::ranges::{Owner, Pending, Registry};
#[cfg(any(debug_assertions, feature = "checked-cells"))]
use std::cell::{OnceCell, RefCell};
#[cfg(any(debug_assertions, feature = "checked-cells"))]
use std::sync::{Arc, Mutex};

#[cfg(any(debug_assertions, feature = "checked-cells"))]
static FILES: Registry = Registry::new();

#[cfg(any(debug_assertions, feature = "checked-cells"))]
thread_local! {
    static CURRENT: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

#[cfg(any(debug_assertions, feature = "checked-cells"))]
pub(super) fn observe(owner: &OnceCell<Arc<Owner>>, start: usize, size: usize) {
    CURRENT.with_borrow_mut(|current| {
        if let Some(pending) = current {
            pending.observe(owner.get_or_init(|| FILES.owner()), start, start + size);
        }
    });
}

#[cfg(any(debug_assertions, feature = "checked-cells"))]
pub fn contains(addr: usize) -> bool {
    FILES.contains(addr)
}

#[derive(Default)]
pub struct FileRecords {
    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    parsed: Mutex<Option<Pending>>,
}

impl FileRecords {
    /// Record the parser's allocations before the file leaves the parsing thread.
    #[inline]
    pub fn parse<T>(parse: impl FnOnce() -> T, records: impl FnOnce(&T) -> &Self) -> T {
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        if crate::ptr::shared_check::enabled() {
            let (file, pending) = collect(parse);
            *records(&file).parsed.lock().unwrap() = Some(pending);
            return file;
        }
        let _ = records;
        parse()
    }

    /// Publish both passes while the caller holds the file's bind-once guard.
    #[inline]
    pub fn bind(&self, bind: impl FnOnce()) {
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        if crate::ptr::shared_check::enabled() {
            let ((), pending) = collect(bind);
            let parsed = self.parsed.lock().unwrap().take();
            if let Some(parsed) = parsed {
                FILES.publish(parsed);
            }
            FILES.publish(pending);
            return;
        }
        bind();
    }
}

#[cfg(any(debug_assertions, feature = "checked-cells"))]
fn collect<T>(f: impl FnOnce() -> T) -> (T, Pending) {
    struct Restore(Option<Pending>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Pending::new())));
    (f(), CURRENT.take().unwrap())
}
