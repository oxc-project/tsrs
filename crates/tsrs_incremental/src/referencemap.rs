// Port of execute/incremental/referencemap.go.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use rustc_hash::FxHashMap;
use tsrs_core::collections::{Set, SyncMap};
use tsrs_core::tspath::Path;

/// A file's referenced paths (Go's `*collections.Set[tspath.Path]` in the reference map).
///
/// Every file references the files declaring its checker's ambient modules (~390 on the 38k-file codebase, ~15 M
/// entries over all files), so a set computed from the program keeps that part once per checker (`shared`) and only
/// its own paths per file (`own`, disjoint from `shared` minus `skip`). `skip` is the file itself when it declares an
/// ambient module: its own set does not reference it through that part.
///
/// A set read from a tsbuildinfo stays the list of file ids it was written as, sorted: four bytes a path where a
/// hash set of paths takes about 26. An unchanged file keeps its old set in the new snapshot, so on a warm run these
/// lists are most of the reference map (vscode: 1.96 M entries in 8,786 lists, 48.5 MiB as path sets).
/// Only set operations are offered (size, membership, unordered iteration, equality as sets).
pub struct RefSet(Repr);

enum Repr {
    Computed { own: Set<Path>, shared: Option<Arc<Set<Path>>>, skip: Option<Path> },
    // Sorted, distinct indices into `table.paths`, each the first index of its path.
    Listed { indices: Box<[u32]>, table: Arc<PathTable> },
}

/// The paths a tsbuildinfo names by file id, shared by every reference set read from it.
pub struct PathTable {
    paths: Vec<Path>,
    // The first index of each path: two file names can map to one path (a case-insensitive file system), and a set
    // holds that path once.
    index: FxHashMap<Path, u32>,
    // `index[paths[i]]` for every `i`, so that making a set from file ids hashes no path.
    first: Vec<u32>,
}

impl PathTable {
    /// `paths[i]` is the path of file id `i + 1`.
    pub fn new(paths: Vec<Path>) -> Arc<PathTable> {
        let mut index = FxHashMap::with_capacity_and_hasher(paths.len(), rustc_hash::FxBuildHasher);
        let first = paths
            .iter()
            .enumerate()
            .map(|(i, path)| *index.entry(path.clone()).or_insert(i as u32))
            .collect();
        Arc::new(PathTable { paths, index, first })
    }
}

impl Default for RefSet {
    fn default() -> RefSet {
        RefSet::flat(Set::default())
    }
}

impl RefSet {
    pub fn flat(own: Set<Path>) -> RefSet {
        RefSet(Repr::Computed { own, shared: None, skip: None })
    }

    /// `own` must not contain a path of `shared` other than `skip`; `skip`, if given, must be in `shared`.
    pub fn split(own: Set<Path>, shared: Arc<Set<Path>>, skip: Option<Path>) -> RefSet {
        RefSet(Repr::Computed { own, shared: Some(shared), skip })
    }

    /// The paths of `file_ids` in `table`. The ids are one-based, as in a tsbuildinfo's `fileIdsList`.
    pub fn listed(file_ids: &[u32], table: &Arc<PathTable>) -> RefSet {
        let mut indices: Vec<u32> =
            file_ids.iter().map(|&file_id| table.first[file_id as usize - 1]).collect();
        indices.sort_unstable();
        indices.dedup();
        RefSet(Repr::Listed { indices: indices.into_boxed_slice(), table: Arc::clone(table) })
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Repr::Computed { own, shared, skip } => {
                own.len()
                    + shared.as_ref().map_or(0, |shared| shared.len() - usize::from(skip.is_some()))
            }
            Repr::Listed { indices, .. } => indices.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has(&self, path: &Path) -> bool {
        match &self.0 {
            Repr::Computed { own, shared, skip } => {
                own.has(path)
                    || shared
                        .as_ref()
                        .is_some_and(|shared| shared.has(path) && skip.as_ref() != Some(path))
            }
            Repr::Listed { indices, table } => {
                table.index.get(path).is_some_and(|index| indices.binary_search(index).is_ok())
            }
        }
    }

    /// For a set with a shared part: its own paths, the shared part and the path left out of the shared part.
    pub(crate) fn split_parts(&self) -> Option<(&Set<Path>, &Arc<Set<Path>>, Option<&Path>)> {
        match &self.0 {
            Repr::Computed { own, shared: Some(shared), skip } => {
                Some((own, shared, skip.as_ref()))
            }
            _ => None,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Path> {
        let (own, shared, skip, listed) = match &self.0 {
            Repr::Computed { own, shared, skip } => {
                (Some(own), shared.as_ref(), skip.as_ref(), None)
            }
            Repr::Listed { indices, table } => (None, None, None, Some((indices, table))),
        };
        own.into_iter()
            .flat_map(|own| own.keys().iter())
            .chain(
                shared
                    .into_iter()
                    .flat_map(|shared| shared.keys().iter())
                    .filter(move |&path| Some(path) != skip),
            )
            .chain(listed.into_iter().flat_map(|(indices, table)| {
                indices.iter().map(move |&index| &table.paths[index as usize])
            }))
    }
}

impl PartialEq for RefSet {
    fn eq(&self, other: &RefSet) -> bool {
        self.len() == other.len() && self.iter().all(|path| other.has(path))
    }
}

#[derive(Default)]
pub struct ReferenceMap {
    references: SyncMap<Path, Arc<RefSet>>,
    // Go builds `referencedBy` once (`sync.Once`), from the references stored at the first query. Here that
    // snapshot is `groups`: the files grouped by the reference set they share (files read from a tsbuildinfo
    // share one set per id list). The first `SCAN_QUERIES` queries test each distinct set for the path; after
    // that the inverted map is built from the same snapshot. Either way the answer is the one Go's map gives.
    // A leaf edit asks once or twice, and inverting the ~15 M references of the 38k-file codebase costs ~1 s.
    groups: OnceLock<Vec<(Arc<RefSet>, Vec<Path>)>>,
    queries: AtomicUsize,
    // Referenced path -> indices into `groups` of the sets that contain it.
    referenced_by: OnceLock<FxHashMap<Path, Vec<u32>>>,
}

const SCAN_QUERIES: usize = 256;

impl ReferenceMap {
    // referencemap.go:18, for a set that other entries share.
    pub(crate) fn store_shared_references(&self, path: Path, refs: Arc<RefSet>) {
        self.references.store(path, refs);
    }

    // referencemap.go:22
    pub fn get_references(&self, path: &Path) -> Option<Arc<RefSet>> {
        self.references.load(path)
    }

    // referencemap.go:27
    pub(crate) fn get_paths_with_references(&self) -> Vec<Path> {
        self.references.keys()
    }

    // referencemap.go:31. Unordered, like Go's `maps.Keys`; every caller sorts it.
    pub(crate) fn get_referenced_by(&self, path: &Path) -> Vec<Path> {
        let groups = self.groups.get_or_init(|| {
            let mut index: FxHashMap<*const RefSet, usize> = FxHashMap::default();
            let mut groups: Vec<(Arc<RefSet>, Vec<Path>)> = Vec::new();
            self.references.range(|key, value| {
                let i = *index.entry(Arc::as_ptr(value)).or_insert_with(|| {
                    groups.push((Arc::clone(value), Vec::new()));
                    groups.len() - 1
                });
                groups[i].1.push(key.clone());
                true
            });
            groups
        });
        let mut result = Vec::new();
        if self.referenced_by.get().is_none()
            && self.queries.fetch_add(1, Ordering::Relaxed) < SCAN_QUERIES
        {
            result.extend(
                groups
                    .iter()
                    .filter_map(
                        |(refs, owners)| {
                            if refs.has(path) { Some(owners.iter().cloned()) } else { None }
                        },
                    )
                    .flatten(),
            );
            return result;
        }
        let referenced_by = self.referenced_by.get_or_init(|| {
            let mut referenced_by: FxHashMap<Path, Vec<u32>> = FxHashMap::default();
            for (i, (refs, _)) in groups.iter().enumerate() {
                for r in refs.iter() {
                    match referenced_by.get_mut(r) {
                        Some(sets) => sets.push(i as u32),
                        None => {
                            referenced_by.insert(r.clone(), vec![i as u32]);
                        }
                    }
                }
            }
            referenced_by
        });
        if let Some(sets) = referenced_by.get(path) {
            result.extend(sets.iter().flat_map(|&i| groups[i as usize].1.iter().cloned()));
        }
        result
    }
}
