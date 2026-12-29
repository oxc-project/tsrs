//! Storage for the independent snapshot histories of a standalone API server.
//!
//! A wire response owns its bytes. We can therefore keep the compiler borrow
//! inside the graph, even while another request is using a different graph.
//! An update inherits its base graph so unchanged programs can still be shared.
//! A failed creation has no handles, and drops its partially constructed graph.
#![forbid(unsafe_code)]
#![expect(
    clippy::future_not_send,
    clippy::mem_forget,
    reason = "ouroboros generates unused async constructors and moves the pinned owner during teardown"
)]

use super::{ApiError, ApiResult, Params, Session, SessionOptions};
use std::sync::{Arc, Mutex, Weak, atomic::AtomicU64};
use tsrs_compiler::ProgramStorage;
use tsrs_core::scoped::Callbacks;
use tsrs_tsoptions::ConfigStorage;

#[ouroboros::self_referencing]
struct Graph {
    options: SessionOptions,
    #[borrows(options)]
    #[not_covariant]
    config: ConfigStorage<'this>,
    #[borrows(config)]
    #[not_covariant]
    program: ProgramStorage<'this>,
    #[borrows(program)]
    #[not_covariant]
    local: Arc<Callbacks<'this>>,
    #[borrows(options, program)]
    #[not_covariant]
    session: Arc<Session<'this>>,
}

/// A standalone connection only returns wire data. It can borrow its root
/// session directly on each transport thread, just as it borrows a snapshot.
pub struct Server(Arc<Graph>);

impl Server {
    pub(crate) fn new(options: SessionOptions) -> Self {
        Self(create(None, options))
    }

    pub(crate) fn with_session<R>(&self, f: impl for<'db> FnOnce(&Session<'db>) -> R) -> R {
        self.0.with_session(|session| f(session))
    }
}

fn create(parent: Option<&Session<'_>>, options: SessionOptions) -> Arc<Graph> {
    Arc::new_cyclic(|weak: &Weak<Graph>| {
        let weak = std::sync::Weak::clone(weak);
        GraphBuilder {
            options,
            config_builder: |_| {
                let mut config = ConfigStorage::new();
                config.files = tsrs_ast::FileStorage::independent(65_536, "file");
                config
            },
            program_builder: |config| ProgramStorage::new(config),
            local_builder: |program| {
                let local = Callbacks::new(move |event| {
                    if let Some(owner) = weak.upgrade() {
                        owner.with_local(|callbacks| callbacks.dispatch(&event));
                    }
                });
                local.bind(&program.workers);
                local
            },
            session_builder: |options, program| match parent {
                Some(parent) => Session::standalone(program, options.clone(), None, Some(parent)),
                None => Session::new_server(program, options.clone()),
            },
        }
        .build()
    })
}

struct Entry {
    graph: Arc<Graph>,
    requests: usize,
}

pub(super) struct Graphs {
    options: SessionOptions,
    pub(super) ids: Arc<AtomicU64>,
    pub(super) versions: Arc<tsrs_project::ParseVersions>,
    entries: Mutex<Option<Vec<Entry>>>,
}

pub(super) struct Checkout<'a> {
    graphs: &'a Graphs,
    graph: Arc<Graph>,
}

impl Checkout<'_> {
    pub(super) fn with_session<R>(&self, f: impl for<'db> FnOnce(&Session<'db>) -> R) -> R {
        self.graph.with_session(|session| f(session))
    }
}

impl Drop for Checkout<'_> {
    fn drop(&mut self) {
        let mut state = self.graphs.entries.lock().unwrap();
        let Some(entries) = state.as_mut() else { return };
        let i =
            entries.iter().position(|e| Arc::ptr_eq(&self.graph, &e.graph)).expect("active graph");
        let entry = &mut entries[i];
        entry.requests -= 1;
        if entry.requests == 0
            && !self.with_session(|s| {
                s.snapshots.read().unwrap().as_ref().is_some_and(|m| !m.is_empty())
                    || s.source_files.has_leases()
            })
        {
            entries.swap_remove(i);
        }
    }
}

impl Graphs {
    pub(super) fn new(options: SessionOptions) -> Self {
        Self {
            options,
            ids: Arc::default(),
            versions: Arc::default(),
            entries: Mutex::new(Some(Vec::new())),
        }
    }

    pub(super) fn close(&self) {
        let entries = self.entries.lock().unwrap().take();
        for entry in entries.into_iter().flatten() {
            entry.graph.with_session(|s| s.close());
        }
    }

    pub(super) fn with_source<R>(
        &self,
        descriptor: &tsrs_core::json::Value,
        f: impl for<'db, 'a> FnOnce(tsrs_api_codec::LeasedSource<'db, 'a>) -> R,
    ) -> Option<R> {
        // A lease pins its graph for this entire operation. In particular a
        // concurrent release cannot invalidate a node while it is being read.
        let graphs = self
            .entries
            .lock()
            .unwrap()
            .as_ref()?
            .iter()
            .map(|entry| Arc::clone(&entry.graph))
            .collect::<Vec<_>>();
        let mut read = Some(f);
        graphs.iter().find_map(|graph| {
            graph.with_session(|s| {
                let lease = s.acquire_cached_source_file(descriptor).ok()?;
                Some(read.take().unwrap()(lease.source_file()))
            })
        })
    }

    pub(super) fn for_snapshot(&self, handle: u64) -> ApiResult<Option<Checkout<'_>>> {
        let mut state = self.entries.lock().unwrap();
        let entries = state.as_mut().ok_or_else(|| ApiError::client("session is closed"))?;
        for entry in entries.iter_mut() {
            if entry.graph.with_session(|s| {
                s.snapshots.read().unwrap().as_ref().is_some_and(|m| m.contains_key(&handle))
            }) {
                entry.requests += 1;
                return Ok(Some(Checkout { graphs: self, graph: Arc::clone(&entry.graph) }));
            }
        }
        Ok(None)
    }

    pub(super) fn select(
        &self,
        parent: &Session<'_>,
        method: &str,
        p: Params<'_>,
    ) -> ApiResult<Option<Checkout<'_>>> {
        if matches!(method, "createSnapshot" | "createSourceFile" | "createSourceFileFromFile") {
            let graph = create(Some(parent), self.options.clone());
            let mut state = self.entries.lock().unwrap();
            let entries = state.as_mut().ok_or_else(|| ApiError::client("session is closed"))?;
            entries.push(Entry { graph: Arc::clone(&graph), requests: 1 });
            return Ok(Some(Checkout { graphs: self, graph }));
        }
        let symbol = Params(p.get("symbol"));
        let snapshot = p
            .opt_u64("snapshot")
            .unwrap_or_default()
            .unwrap_or_else(|| symbol.u64("snapshot").unwrap_or_default());
        if snapshot != 0 {
            return self.for_snapshot(snapshot);
        }
        let building = p.u64("inProgressSnapshot").unwrap_or_default();
        let lease = p.u64("lease").unwrap_or_default();
        let file = if matches!(
            method,
            "getSymbolOfDeclaration" | "getCachedSourceFile" | "retainSourceFile"
        ) {
            Some(p.get("file"))
        } else if let tsrs_core::json::Value::Object(_) = symbol.get("file") {
            Some(symbol.get("file"))
        } else {
            None
        };
        if building == 0 && lease == 0 && file.is_none() {
            return Ok(None);
        }

        // Never invoke a file system callback while holding the directory lock.
        let candidates = {
            let state = self.entries.lock().unwrap();
            let entries = state.as_ref().ok_or_else(|| ApiError::client("session is closed"))?;
            entries.iter().map(|e| Arc::clone(&e.graph)).collect::<Vec<_>>()
        };
        for graph in candidates {
            if !graph.with_session(|s| {
                if building != 0 {
                    return s.module_resolvers.building(building);
                }
                if lease != 0 {
                    return s.source_files.contains_lease(lease);
                }
                file.is_some_and(|file| s.has_cached_file(file))
            }) {
                continue;
            }
            let mut state = self.entries.lock().unwrap();
            let entries = state.as_mut().ok_or_else(|| ApiError::client("session is closed"))?;
            if let Some(entry) = entries.iter_mut().find(|e| Arc::ptr_eq(&graph, &e.graph)) {
                entry.requests += 1;
                return Ok(Some(Checkout { graphs: self, graph }));
            }
        }
        // Let the regular handler report invalid or expired identifiers.
        Ok(None)
    }
}

impl Session<'_> {
    pub(crate) fn should_reopen(&self) -> bool {
        self.history.as_ref().is_some_and(|versions| versions.should_rebuild())
    }

    /// An update normally inherits its base graph. After enough evictions,
    /// try giving this branch a fresh owner. The registry still keeps existing
    /// branches, leases and in-flight requests on their original graph.
    pub(crate) fn install_graph<R>(
        &self,
        build: impl for<'db> FnOnce(&Session<'db>) -> Option<(super::SnapshotData<'db>, R)>,
    ) -> Option<R> {
        let graphs = self.siblings.upgrade()?;
        let graph = create(Some(self), graphs.options.clone());
        let result = graph.with_session(|s| {
            let (data, response) = build(s)?;
            s.register_snapshot(data).ok()?;
            Some(response)
        })?;
        let mut state = graphs.entries.lock().unwrap();
        state.as_mut()?.push(Entry { graph, requests: 0 });
        Some(result)
    }
}
