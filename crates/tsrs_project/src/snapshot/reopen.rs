use super::*;
use crate::overlayfs::FileContent;
use crate::overlayfs::ToPath;
use crate::project::{Handle, Kind};
use tsrs_core::tspath;
use tsrs_vfs::{Entries, FileInfo};

pub struct Identity {
    pub(super) id: u64,
    pub(super) handles: Arc<FxHashMap<ID, Handle>>,
}

// Only the files and directories already loaded into this snapshot. The
// compiler host is frozen against the original SnapshotFS before publication.
struct Inputs {
    snapshot: Arc<SnapshotFS>,
    configs: FxHashMap<Path, String>,
    buffers: Vec<String>,
    path: ToPath,
    case_sensitive: bool,
}

impl FS for Inputs {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.case_sensitive
    }
    fn file_exists(&self, path: &str) -> bool {
        self.snapshot.cache_files.contains_key(&(self.path)(path))
            || self.configs.contains_key(&(self.path)(path))
    }
    fn read_file(&self, path: &str) -> Option<String> {
        self.snapshot
            .cache_files
            .get(&(self.path)(path))
            .map(|f| f.content().to_owned())
            .or_else(|| self.configs.get(&(self.path)(path)).cloned())
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.snapshot.cache_directories.contains_key(&(self.path)(path))
    }
    fn get_accessible_entries(&self, path: &str) -> Entries {
        let Some(directory) = self.snapshot.cache_directories.get(&(self.path)(path)) else {
            return Entries::default();
        };
        let mut entries = crate::snapshotfs::merge_cached_directory_entries(
            &Entries::default(),
            directory,
            |path| self.snapshot.cache_files.contains_key(path),
            self.case_sensitive,
        );
        // A cold read lists entries in name order. Iterating the cache map
        // directly can give the reconstructed program a different root order.
        for file in &self.buffers {
            if (self.path)(&tspath::get_directory_path(file)) == (self.path)(path) {
                let name = tspath::get_base_file_name(file);
                if !entries.files.contains(&name) {
                    entries.files.push(name);
                }
            }
        }
        entries.files.sort_unstable();
        entries.directories.sort_unstable();
        entries
    }
    fn stat(&self, _path: &str) -> Option<FileInfo> {
        None
    }
    fn realpath(&self, path: &str) -> String {
        path.to_owned()
    }
    fn write_file(&self, _: &str, _: &str) -> Result<(), String> {
        Err("read-only".to_owned())
    }
    fn append_file(&self, _: &str, _: &str) -> Result<(), String> {
        Err("read-only".to_owned())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        Err("read-only".to_owned())
    }
    fn chtimes(
        &self,
        _: &str,
        _: std::time::SystemTime,
        _: std::time::SystemTime,
    ) -> Result<(), String> {
        Err("read-only".to_owned())
    }
}

impl<'db> SnapshotHost<'db> {
    /// Reopen configured and inferred projects in an independent graph.
    /// Only cached inputs supply file contents and directory listings.
    pub fn reopen_snapshot(self: &Arc<Self>, source: &Snapshot<'_>) -> Option<Arc<Snapshot<'db>>> {
        self.reopen_with_edit(source, None)
    }

    pub fn reopen_with_edit(
        self: &Arc<Self>,
        source: &Snapshot<'_>,
        edit: Option<&PreparedEdit>,
    ) -> Option<Arc<Snapshot<'db>>> {
        if !source.overlays().is_empty() {
            return None;
        }
        self.reopen_inner(source, edit, false)
    }

    pub(crate) fn reopen_editor(
        self: &Arc<Self>,
        source: &Snapshot<'_>,
    ) -> Option<Arc<Snapshot<'db>>> {
        self.reopen_inner(source, None, true)
    }

    fn reopen_inner(
        self: &Arc<Self>,
        source: &Snapshot<'_>,
        edit: Option<&PreparedEdit>,
        editor: bool,
    ) -> Option<Arc<Snapshot<'db>>> {
        let old = &source.project_collection;
        let overlays = source.overlays();
        let inputs_fs = match edit {
            Some(edit) if edit.belongs_to(source) && edit.changes.changed.len() == 1 => {
                Arc::clone(&edit.fs)
            }
            Some(_) => return None,
            None => Arc::clone(&source.fs),
        };
        let state = &old.api_state;
        if (!editor && state.open_projects.is_empty() && state.open_files.is_empty())
            || state.open_files.values().any(|file| file.ref_count != 1)
            || (editor
                && (overlays.is_empty()
                    || overlays.keys().any(|path| old.get_default_project(path).is_none())))
            || source.fs.cache_files.values().any(|file| file.needs_reload)
            || !source.fs.node_modules_realpath_aliases.is_empty()
            || source.compiler_options_for_inferred_projects.is_some()
            || self.content_mapper_host.is_some()
            || !source.inferred_project_content_mappers.is_empty()
            || !source.config_file_registry.content_mappers().extensions.is_empty()
        {
            return None;
        }
        let mut configs = FxHashMap::default();
        let mut handles = FxHashMap::default();
        let mut open = Set::default();
        for project in old.projects() {
            if !matches!(project.kind, Kind::Configured | Kind::Inferred)
                || project.is_dirty()
                || !project.command_line?.project_references().is_empty()
                || !project.command_line?.errors.is_empty()
                || project.module_resolver_factory.is_some()
                || !project.get_program()?.duplicate_source_files().is_empty()
                || !project.typings_files.is_empty()
            {
                return None;
            }
            handles.insert(project.id(), project.handle());
            // Inferred roots come from the open files and editor buffers.
            // They have no config path and still need their project handle.
            if project.kind == Kind::Inferred {
                continue;
            }
            if !source.fs.cache_files.contains_key(project.config_file_path()) {
                configs.insert(
                    project.config_file_path().clone(),
                    project.command_line?.config_file?.source_file.text().to_owned(),
                );
            }
            match state.open_projects.get(project.config_file_path()) {
                Some(1) => {
                    open.add(project.config_file_name().to_owned());
                }
                None => {}
                Some(_) => return None,
            }
        }
        if open.len() != state.open_projects.len() {
            return None;
        }
        let inputs = Inputs {
            configs,
            buffers: overlays.values().map(|o| o.base.file_name.clone()).collect(),
            snapshot: Arc::clone(&inputs_fs),
            path: Arc::clone(&self.to_path),
            case_sensitive: source.fs.fs.use_case_sensitive_file_names(),
        };
        let root = self.new_snapshot(
            if edit.is_some() { source.id } else { source.parent_id },
            inputs_fs,
            Arc::default(),
            None,
            source.user_preferences.clone(),
            source.auto_imports.clone(),
            source.auto_imports_watch.clone(),
        );
        let mut change = SnapshotChange {
            fs: Some(FsRef::Host(Arc::new(inputs))),
            file_system_override: source.file_system_override,
            api_request: Some(Arc::new(APISnapshotRequest {
                open_projects: Some(open),
                open_files: (!state.open_files.is_empty()).then(|| {
                    state
                        .open_files
                        .iter()
                        .map(|(path, file)| (path.clone(), file.file_name.clone()))
                        .collect()
                }),
                ..Default::default()
            })),
            reopening: Some(Identity {
                id: edit.map_or(source.id, |edit| edit.id),
                handles: Arc::new(handles),
            }),
            ..Default::default()
        };
        if editor {
            change.api_request = None;
            // All overlays are already open. Rebuild the projects for each
            // requested document from the same snapshot, without replaying
            // a sequence of didOpen events or changing the overlay versions.
            let documents = &mut change.resource_request.documents;
            documents.extend(
                overlays
                    .values()
                    .map(|overlay| lsconv::file_name_to_document_uri(&overlay.base.file_name)),
            );
            documents.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        let fresh = root.clone_snapshot(
            self.db,
            &Context::background(),
            change,
            Arc::clone(&overlays),
            None,
            None,
        );
        root.deref();
        if fresh.api_error.is_some()
            || !equivalent(old, &fresh.project_collection, edit.map(|edit| &edit.path))
            || (editor && !inherit_watches(source, &fresh))
            || !overlays.keys().all(|path| {
                let Some(project) = old.get_default_project(path) else { return false };
                fresh
                    .project_collection
                    .get_default_project(path)
                    .is_some_and(|p| p.id() == project.id())
            })
        {
            fresh.deref();
            return None;
        }
        Some(fresh)
    }
}

fn inherit_watches(before: &Snapshot<'_>, after: &Snapshot<'_>) -> bool {
    use crate::watch::inherit_registrations;
    // Closing a buffer removes its cached config lookup as well as its
    // watcher. Preserve the nearest config and any ancestor queries too.
    let names = &before.config_file_registry.config_file_names;
    let current = &after.config_file_registry.config_file_names;
    if names.len() != current.len()
        || !names.iter().all(|(key, prior)| {
            current.get(key).is_some_and(|next| {
                prior.nearest_config_file_name == next.nearest_config_file_name
                    && prior.ancestors == next.ancestors
            })
        })
    {
        return false;
    }
    let a = &before.config_file_registry.configs;
    let b = &after.config_file_registry.configs;
    a.len() == b.len()
        && a.iter().all(|(key, old)| {
            b.get(key).is_some_and(|new| {
                old.retaining_open_files == new.retaining_open_files
                    && inherit_registrations(
                        old.root_files_watch.as_deref(),
                        new.root_files_watch.as_deref(),
                    )
            })
        })
        && inherit_registrations(
            before.auto_imports_watch.as_deref(),
            after.auto_imports_watch.as_deref(),
        )
        && before.project_collection.projects().iter().all(|old| {
            let Some(new) = after.project_collection.get_project(&old.id()) else { return false };
            inherit_registrations(
                old.program_files_watch.as_deref(),
                new.program_files_watch.as_deref(),
            ) && inherit_registrations(old.typings_watch.as_deref(), new.typings_watch.as_deref())
                && inherit_registrations(
                    old.content_mapper_watch.as_deref(),
                    new.content_mapper_watch.as_deref(),
                )
        })
}

fn equivalent(
    old: &ProjectCollection<'_>,
    fresh: &ProjectCollection<'_>,
    edited: Option<&Path>,
) -> bool {
    if old.api_state != fresh.api_state || old.projects().len() != fresh.projects().len() {
        return false;
    }
    // A file can belong to several projects. Preserve the default
    // assignment chosen when the API originally opened it.
    if !old.api_state.open_files.keys().all(|path| {
        let Some(project) = old.get_default_project(path) else { return false };
        fresh.get_default_project(path).is_some_and(|p| p.id() == project.id())
    }) {
        return false;
    }
    old.projects().iter().all(|p| {
        let Some(q) = fresh.get_project(&p.id()) else {
            return false;
        };
        if p.kind != q.kind
            || p.handle() != q.handle()
            || (p.kind == Kind::Configured && p.config_file_name() != q.config_file_name())
            || q.is_dirty()
        {
            return false;
        }
        let (Some(a), Some(b)) = (p.command_line, q.command_line) else {
            return false;
        };
        if !b.errors.is_empty()
            || a.file_names() != b.file_names()
            || !b.project_references().is_empty()
        {
            return false;
        }
        let (Some(a), Some(b)) = (p.get_program(), q.get_program()) else {
            return false;
        };
        if *a.options() != *b.options()
            || !b.duplicate_source_files().is_empty()
            || a.get_source_files().len() != b.get_source_files().len()
            || a.module_resolution_error().is_some()
            || b.module_resolution_error().is_some()
        {
            return false;
        }
        for (x, y) in a.get_source_files().iter().zip(b.get_source_files()) {
            let path = x.path();
            if path != y.path()
                || Arc::ptr_eq(x.api_version(), y.api_version()) == (edited == Some(path))
                || a.get_source_file_meta_data(path) != b.get_source_file_meta_data(path)
                || a.is_source_file_from_external_library(*x)
                    != b.is_source_file_from_external_library(*y)
                || a.is_source_file_default_library(path) != b.is_source_file_default_library(path)
            {
                return false;
            }
        }
        same_resolutions(a.get_resolved_modules(), b.get_resolved_modules(), |x, y| {
            !x.resolved_using_extra_extensions
                && !y.resolved_using_extra_extensions
                && !x.is_custom_resolution
                && !y.is_custom_resolution
                && x.resolved_file_name == y.resolved_file_name
                && x.extension() == y.extension()
                && x.resolved_using_ts_extension == y.resolved_using_ts_extension
                && x.is_external_library_import == y.is_external_library_import
                && x.package_id == y.package_id
                && x.alternate_result.is_empty()
                && y.alternate_result.is_empty()
                && x.unclaimed_content_mapper_file.is_empty()
                && y.unclaimed_content_mapper_file.is_empty()
                && x.resolution_diagnostics.is_empty()
                && y.resolution_diagnostics.is_empty()
                && x.original_path.is_empty()
                && y.original_path.is_empty()
        }) && same_resolutions(
            a.get_resolved_type_reference_directives(),
            b.get_resolved_type_reference_directives(),
            |x, y| {
                x.primary == y.primary
                    && x.resolved_file_name == y.resolved_file_name
                    && x.package_id == y.package_id
                    && x.is_external_library_import == y.is_external_library_import
                    && x.resolution_diagnostics.is_empty()
                    && y.resolution_diagnostics.is_empty()
                    && x.original_path.is_empty()
                    && y.original_path.is_empty()
            },
        )
    })
}

// Compare each import in its own resolution mode. File identity alone does
// not include package identity, the way a file was found or type roots.
fn same_resolutions<T, U>(
    first: &FxHashMap<Path, tsrs_module::ModeAwareCache<'_, T>>,
    second: &FxHashMap<Path, tsrs_module::ModeAwareCache<'_, U>>,
    same: impl Fn(&T, &U) -> bool,
) -> bool {
    first.len() == second.len()
        && first.iter().all(|(path, entries)| {
            let Some(next) = second.get(path) else {
                return false;
            };
            entries.len() == next.len()
                && entries.iter().all(|(key, x)| {
                    tsrs_module::mode_aware_cache_get(next, key.name(), key.mode)
                        .is_some_and(|y| same(x, y))
                })
        })
}

/// File notification applied exactly once before choosing the owner of
/// the new program. A failed reopen continues from the same state and ID.
pub struct PreparedEdit {
    source: Arc<SnapshotFS>,
    parent: u64,
    pub(super) id: u64,
    pub(super) fs: Arc<SnapshotFS>,
    pub(super) changes: FileChangeSummary,
    path: Path,
}

impl PreparedEdit {
    pub(crate) fn belongs_to(&self, snapshot: &Snapshot<'_>) -> bool {
        self.parent == snapshot.id && Arc::ptr_eq(&self.source, &snapshot.fs)
    }
}

impl Snapshot<'_> {
    /// Only a single, already cached root can be updated in a fresh graph
    /// without comparing two complete project collections after the edit.
    pub fn prepare_edit(
        &self,
        req: &APISnapshotRequest<'_>,
        changes: &FileChangeSummary,
    ) -> Option<Box<PreparedEdit>> {
        if !req.ensure_all_programs
            || req.ensure_programs.is_some()
            || req.user_preferences.is_some()
            || !req.prepare_auto_imports.0.is_empty()
            || req.open_projects.is_some()
            || req.close_projects.is_some()
            || req.open_files.is_some()
            || req.close_files.is_some()
            || !req.create_programs.is_empty()
            || !req.reconfigure_programs.is_empty()
            || req.remove_programs.is_some()
            || !req.ensure_files.is_empty()
            || req.layered_file_system.is_some()
            || req.replace_file_system
            || !self.file_system_override
            || changes.changed.len() != 1
            || !changes.created.is_empty()
            || !changes.deleted.is_empty()
            || changes.invalidate_all
            || !changes.disk_changed.is_empty()
            || !changes.opened.0.is_empty()
            || !changes.closed.is_empty()
            || !changes.reopened.0.is_empty()
            || !self.project_collection.api_state.open_files.is_empty()
            || !self.overlays().is_empty()
            || self.auto_imports.as_ref().is_some_and(|a| !a.is_empty())
            || self.host.content_mapper_host.is_some()
            || !self.fs.node_modules_realpath_aliases.is_empty()
        {
            return None;
        }
        let mut projects = self.project_collection.projects();
        if projects.len() != 1 {
            return None;
        }
        let project = projects.pop()?;
        if project.kind != Kind::Configured
            || project.is_dirty()
            || !project.command_line?.project_references().is_empty()
            || project.module_resolver_factory.is_some()
            || !project.command_line?.errors.is_empty()
        {
            return None;
        }
        let name = changes.changed.keys().iter().next()?.file_name();
        let path = (self.host.to_path)(&name);
        let entry = self.fs.cache_files.get(&path)?;
        let file = project.get_program()?.get_source_file_by_path(&path)?;
        if entry.base.file_name != name
            || entry.needs_reload
            || !entry.realpath_path.is_empty()
            || file.is_declaration_file()
            || file.is_content_mapper_supplemental()
            || !file.content_mapper().is_empty()
            || !project.command_line?.file_names().contains(&name)
        {
            return None;
        }
        let overlays = self.overlays();
        let fs = new_snapshot_fs_builder_from_source(
            layer_overlay_file_system(
                &FsRef::Host(Arc::clone(req.file_system.as_ref()?)),
                Arc::clone(&overlays),
                self.host.options.position_encoding.clone(),
                Arc::clone(&self.host.to_path),
            ),
            Arc::clone(&self.fs.cache_files),
            Arc::clone(&self.fs.cache_directories),
            Arc::clone(&self.fs.node_modules_realpath_aliases),
            Arc::clone(&self.host.to_path),
        );
        let changes = self.process_file_changes(
            &fs,
            changes.clone(),
            &LogTree::nil(),
            None,
            &overlays,
            &overlays,
        );
        let (fs, _) = fs.finalize();
        Some(Box::new(PreparedEdit {
            source: Arc::clone(&self.fs),
            parent: self.id,
            id: self.host.next_snapshot_id(),
            fs: Arc::new(fs),
            changes,
            path,
        }))
    }
}
