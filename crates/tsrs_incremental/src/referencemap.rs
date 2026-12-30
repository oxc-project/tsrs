// Port of execute/incremental/referencemap.go.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};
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

    #[expect(
        clippy::inline_always,
        reason = "Asked for every file of the old snapshot: as a call, a leaf edit took 1.2% more instructions"
    )]
    #[inline(always)]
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

    // For a set read from a tsbuildinfo: its indices and the table they point into.
    fn listed_parts(&self) -> Option<(&[u32], &Arc<PathTable>)> {
        match &self.0 {
            Repr::Listed { indices, table } => Some((indices, table)),
            Repr::Computed { .. } => None,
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

// Inverting a listed set only counts and stores its indices; testing one hashes the path and searches the list.
const LISTED_ENTRIES_PER_TEST: usize = 8;

// The files grouped by the reference set they share, and what inverting those sets costs.
struct RefGroups {
    groups: Vec<(Arc<RefSet>, Vec<Path>)>,
    // What `ReferencedByIndex::new` costs for `groups`, in tests of one set for a path.
    index_cost: usize,
}

impl RefGroups {
    fn new(references: &SyncMap<Path, Arc<RefSet>>) -> RefGroups {
        let mut group_of: FxHashMap<*const RefSet, usize> = FxHashMap::default();
        let mut groups: Vec<(Arc<RefSet>, Vec<Path>)> = Vec::new();
        references.range(|key, value| {
            let i = *group_of.entry(Arc::as_ptr(value)).or_insert_with(|| {
                groups.push((Arc::clone(value), Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push(key.clone());
            true
        });
        let mut shared_parts: FxHashSet<*const Set<Path>> = FxHashSet::default();
        let index_cost = groups
            .iter()
            .map(|(refs, _)| match refs.split_parts() {
                Some((own, shared, _)) => {
                    let new_part = shared_parts.insert(Arc::as_ptr(shared));
                    own.len() + 1 + if new_part { shared.len() } else { 0 }
                }
                None if refs.listed_parts().is_some() => refs.len() / LISTED_ENTRIES_PER_TEST,
                None => refs.len(),
            })
            .sum();
        RefGroups { groups, index_cost }
    }
}

// The inverted map of the groups' sets. A shared part (the files declaring a checker's ambient modules, in nearly
// every file's set) is inverted once, not once per set.
#[derive(Default)]
struct ReferencedByIndex {
    // Path -> the groups whose computed sets contain it outside a shared part.
    own: FxHashMap<Path, Vec<u32>>,
    // Path -> indices into `shared_parts` of the shared parts that contain it.
    shared: FxHashMap<Path, Vec<u32>>,
    // For each distinct shared part, the groups whose sets use it, each with the path it leaves out (`skip`).
    shared_parts: Vec<Vec<(u32, Option<Path>)>>,
    // One for each path table that listed sets point into.
    listed: Vec<ListedIndex>,
}

// The inverted map of the listed sets of one table: the groups whose sets hold `table.paths[i]` are
// `groups[starts[i]..starts[i + 1]]`.
struct ListedIndex {
    table: Arc<PathTable>,
    starts: Vec<usize>,
    groups: Vec<u32>,
}

impl ListedIndex {
    fn new(table: &Arc<PathTable>, sets: &[(u32, &[u32])]) -> ListedIndex {
        // Count each path's sets one slot late, so that filling moves `starts[i + 1]` from the start to the end of
        // path `i`'s groups.
        let mut starts = vec![0; table.paths.len() + 2];
        for &(_, indices) in sets {
            for &index in indices {
                starts[index as usize + 2] += 1;
            }
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut groups = vec![0; starts[starts.len() - 1]];
        for &(group, indices) in sets {
            for &index in indices {
                let next = &mut starts[index as usize + 1];
                groups[*next] = group;
                *next += 1;
            }
        }
        ListedIndex { table: Arc::clone(table), starts, groups }
    }

    fn groups_referencing(&self, path: &Path) -> &[u32] {
        self.table.index.get(path).map_or(&[], |&index| {
            let index = index as usize;
            &self.groups[self.starts[index]..self.starts[index + 1]]
        })
    }
}

impl ReferencedByIndex {
    #[expect(
        clippy::iter_over_hash_type,
        reason = "each path of a set adds to its own entry, so the order does not change the index"
    )]
    fn new(groups: &[(Arc<RefSet>, Vec<Path>)]) -> ReferencedByIndex {
        fn add(map: &mut FxHashMap<Path, Vec<u32>>, path: &Path, i: u32) {
            match map.get_mut(path) {
                Some(indices) => indices.push(i),
                None => {
                    map.insert(path.clone(), vec![i]);
                }
            }
        }
        let mut index = ReferencedByIndex::default();
        let mut part_of: FxHashMap<*const Set<Path>, usize> = FxHashMap::default();
        let mut listed: Vec<(&Arc<PathTable>, Vec<(u32, &[u32])>)> = Vec::new();
        for (i, (refs, _)) in groups.iter().enumerate() {
            let group = i as u32;
            if let Some((indices, table)) = refs.listed_parts() {
                match listed.iter_mut().find(|(other, _)| Arc::ptr_eq(other, table)) {
                    Some((_, sets)) => sets.push((group, indices)),
                    None => listed.push((table, vec![(group, indices)])),
                }
                continue;
            }
            let Some((own, shared, skip)) = refs.split_parts() else {
                for path in refs.iter() {
                    add(&mut index.own, path, group);
                }
                continue;
            };
            for path in own.keys() {
                add(&mut index.own, path, group);
            }
            let part = *part_of.entry(Arc::as_ptr(shared)).or_insert_with(|| {
                let part = index.shared_parts.len();
                for path in shared.keys() {
                    add(&mut index.shared, path, part as u32);
                }
                index.shared_parts.push(Vec::new());
                part
            });
            index.shared_parts[part].push((group, skip.cloned()));
        }
        index.listed =
            listed.into_iter().map(|(table, sets)| ListedIndex::new(table, &sets)).collect();
        index
    }

    // The groups whose sets contain `path`, each once: a set's own paths are disjoint from what it takes from its
    // shared part (`RefSet::split`).
    fn groups_referencing(&self, path: &Path) -> impl Iterator<Item = usize> {
        let own = self.own.get(path).into_iter().flatten().copied();
        let shared = self
            .shared
            .get(path)
            .into_iter()
            .flatten()
            .flat_map(|&part| &self.shared_parts[part as usize])
            .filter(move |(_, skip)| skip.as_ref() != Some(path))
            .map(|&(group, _)| group);
        let listed = self.listed.iter().flat_map(|listed| listed.groups_referencing(path)).copied();
        own.chain(shared).chain(listed).map(|group| group as usize)
    }
}

#[derive(Default)]
pub struct ReferenceMap {
    references: SyncMap<Path, Arc<RefSet>>,
    // Go builds `referencedBy` once (`sync.Once`), from the references stored at the first query. Here that
    // snapshot is `groups`: the files grouped by the reference set they share (files read from a tsbuildinfo
    // share one set per id list). The first queries test each distinct set for the path. Once that has
    // cost about as much as the inverted map would, the map is built from the same snapshot. Either way the answer is
    // the one Go's map gives. A leaf edit asks once or twice, too few to invert the ~15 M references that the
    // 38k-file codebase's tsbuildinfo lists; a change to a widely imported file's declarations asks thousands of
    // times.
    groups: OnceLock<RefGroups>,
    queries: AtomicUsize,
    referenced_by: OnceLock<ReferencedByIndex>,
}

impl ReferenceMap {
    /// Share the immutable sets without copying the reverse index or its query count.
    pub(crate) fn clone_references(&self) -> Self {
        Self { references: self.references.clone_map(), ..Self::default() }
    }

    // referencemap.go:18, for a set that other entries share.
    pub fn store_shared_references(&self, path: Path, refs: Arc<RefSet>) {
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
    pub fn get_referenced_by(&self, path: &Path) -> Vec<Path> {
        let RefGroups { groups, index_cost } =
            self.groups.get_or_init(|| RefGroups::new(&self.references));
        if self.referenced_by.get().is_none() {
            let sets_tested =
                self.queries.fetch_add(1, Ordering::Relaxed).saturating_mul(groups.len());
            if sets_tested < *index_cost {
                return groups
                    .iter()
                    .filter(|(refs, _)| refs.has(path))
                    .flat_map(|(_, owners)| owners.iter().cloned())
                    .collect();
            }
        }
        self.referenced_by
            .get_or_init(|| ReferencedByIndex::new(groups))
            .groups_referencing(path)
            .flat_map(|group| groups[group].1.iter().cloned())
            .collect()
    }
}
