//! Compiler graphs owned by the standalone language server. Only owned
//! messages and connection state pass between compiler lifetimes.
#![forbid(unsafe_code)]
#![expect(
    clippy::future_not_send,
    clippy::mem_forget,
    reason = "ouroboros generates unused async constructors and moves the pinned owner during teardown"
)]
use super::*;
use tsrs_compiler::ProgramStorage;
use tsrs_core::scoped::Endpoint;
use tsrs_tsoptions::ConfigStorage;

#[ouroboros::self_referencing]
pub(super) struct Graph {
    marker: (),
    #[borrows(marker)]
    #[not_covariant]
    config: ConfigStorage<'this>,
    #[borrows(config)]
    #[not_covariant]
    program: ProgramStorage<'this>,
    #[borrows(program)]
    #[not_covariant]
    server: Arc<Server<'this>>,
}

pub(super) type Next = (Graph, Arc<RequestMessage>);

fn graph(connection: Arc<Connection>, history: Arc<project::ParseVersions>) -> Graph {
    GraphBuilder {
        marker: (),
        config_builder: |()| {
            let mut config = ConfigStorage::new();
            config.files = tsrs_core::arena::GraphArena::independent(65_536, "file");
            config
        },
        program_builder: |config| ProgramStorage::new(config),
        server_builder: |db| {
            let cache = project::new_versioned_parse_cache(
                db,
                project::RefCountCacheOptions::default(),
                Some(Arc::clone(&history)),
            );
            Server::attach(db, connection, Some(Arc::new(cache)), Some(history))
        },
    }
    .build()
}

pub(super) fn serve(connection: Arc<Connection>, ctx: &Context) -> Result<(), Error> {
    let mut current = graph(connection, Arc::default());
    let mut resume = None;
    loop {
        let next = current.with_server(|server| {
            server.db.workers.serve(6, workerpool::WORKER_STACK_SIZE, || {
                if server.builtin_watcher.get().is_some() {
                    server.watch_events();
                }
                server.dispatch_loop(ctx, resume)
            })
        })?;
        current = next.0;
        resume = Some(next.1);
    }
}

#[derive(Default)]
pub(super) struct FileEvents {
    active: Option<Endpoint<Vec<lsproto::FileEvent>, ()>>,
    queued: Vec<Vec<lsproto::FileEvent>>,
}

impl FileEvents {
    pub(super) fn deliver(&mut self, changes: Vec<lsproto::FileEvent>) {
        if let Some(active) = &self.active {
            let _ = active.call(changes);
        } else {
            self.queued.push(changes);
        }
    }
}

impl<'db> Server<'db> {
    pub(super) fn attach(
        db: tsrs_compiler::ProgramDb<'db>,
        connection: Arc<Connection>,
        parse_cache: Option<Arc<project::ParseCache<'db>>>,
        history: Option<Arc<project::ParseVersions>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            connection,
            db,
            history,
            parse_cache,
            handlers: handlers(),
            session: OnceLock::new(),
            compiler_options_for_inferred_projects: Mutex::new(None),
            api_sessions: Mutex::new(FxHashMap::default()),
        })
    }

    pub(super) fn watch_events(self: &Arc<Self>) {
        let s = Arc::downgrade(self);
        let background_ctx = self.background_ctx();
        let events = self.db.workers.service(move |changes: Vec<lsproto::FileEvent>| {
            if let Some(s) = s.upgrade()
                && let Some(session) = s.session.get()
            {
                session.did_change_watched_files(s.db, &background_ctx, &changes);
            }
        });
        let mut route = self.file_events.lock().unwrap();
        for changes in route.queued.drain(..) {
            let _ = events.call(changes);
        }
        route.active = Some(events);
    }

    pub(super) fn next_graph(&self) -> Option<Graph> {
        let history = self.history.as_ref()?;
        let session = self.session.get()?;
        if !self.api_sessions.lock().unwrap().is_empty()
            || self.compiler_options_for_inferred_projects.lock().unwrap().is_some()
            || !history.editor_reopen_due()
        {
            return None;
        }
        let options = session.options_for_reopen()?;
        // A watcher event is either in the old session's pending set
        // or queued for the new owner while the old workers drain.
        let mut changes = self.file_events.lock().unwrap();
        let idle = session.prepare_reopen()?;
        if !history.should_reopen_editor() {
            return None;
        }
        let next = graph(Arc::clone(&self.connection), history.for_graph());
        next.with_server(|s| {
            let init = s.session_init(options);
            let fresh = idle.open(s.db, &init)?;
            s.session.set(fresh).ok()
        })?;
        changes.active = None;
        drop(changes);
        session.close();
        Some(next)
    }
}
