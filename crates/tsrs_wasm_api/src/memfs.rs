// Port of tsc/internal/api/wasmreactor/memfs.go: the files mirrored into the reactor by its host.

use std::collections::BTreeMap;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::SystemTime;

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::tspath;
use tsrs_vfs::{Entries, FS, FileInfo, FileMode};

pub struct MemFs {
    case_sensitive: bool,
    tree: RwLock<Tree>,
}

/// Files and directories by canonical path.
#[derive(Default)]
struct Tree {
    files: FxHashMap<String, File>,
    dirs: FxHashMap<String, Dir>,
}

struct File {
    path: String,
    /// WTF-8, as the client sent it: `read` gives an unpaired surrogate back unchanged.
    content: Vec<u8>,
    mod_time: SystemTime,
}

struct Dir {
    path: String,
    /// Children: canonical base name to original base name.
    files: BTreeMap<String, String>,
    dirs: BTreeMap<String, String>,
}

impl MemFs {
    pub fn new(case_sensitive: bool) -> MemFs {
        let fs = MemFs { case_sensitive, tree: RwLock::default() };
        fs.ensure_dir(&mut fs.write_tree(), "/");
        fs
    }

    /// Go's directory paths end in a separator only at a root; tsrs asks for others that do ("../" resolved, for example).
    fn key(&self, path: &str) -> String {
        let is_root = path.len() == tspath::get_root_length(path);
        let path = if is_root { path } else { tspath::remove_trailing_directory_separator(path) };
        tspath::get_canonical_file_name(path, self.case_sensitive)
    }

    fn read_tree(&self) -> RwLockReadGuard<'_, Tree> {
        self.tree.read().unwrap()
    }

    fn write_tree(&self) -> RwLockWriteGuard<'_, Tree> {
        self.tree.write().unwrap()
    }

    fn ensure_dir<'t>(&self, tree: &'t mut Tree, path: &str) -> &'t mut Dir {
        let key = self.key(path);
        if !tree.dirs.contains_key(&key) {
            let parent = tspath::get_directory_path(path);
            if parent != path {
                let name = tspath::get_base_file_name(path);
                self.ensure_dir(tree, &parent).dirs.insert(self.key(&name), name);
            }
        }
        tree.dirs.entry(key).or_insert_with(|| Dir {
            path: path.to_string(),
            files: BTreeMap::new(),
            dirs: BTreeMap::new(),
        })
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.read_tree().files.get(&self.key(path)).map(|file| file.content.clone())
    }

    pub fn write(&self, path: &str, content: Vec<u8>) -> Result<(), String> {
        let mut tree = self.write_tree();
        let key = self.key(path);
        let invalid = || format!("write {path}: invalid argument");
        if tree.dirs.contains_key(&key) {
            return Err(invalid());
        }
        let mod_time = SystemTime::now();
        if let Some(file) = tree.files.get_mut(&key) {
            file.content = content;
            file.mod_time = mod_time;
            return Ok(());
        }
        let mut dir = tspath::get_directory_path(path);
        while !tree.dirs.contains_key(&self.key(&dir)) {
            if tree.files.contains_key(&self.key(&dir)) {
                return Err(invalid());
            }
            let parent = tspath::get_directory_path(&dir);
            if parent == dir {
                break;
            }
            dir = parent;
        }
        let name = tspath::get_base_file_name(path);
        self.ensure_dir(&mut tree, &tspath::get_directory_path(path))
            .files
            .insert(self.key(&name), name);
        tree.files.insert(key, File { path: path.to_string(), content, mod_time });
        Ok(())
    }

    fn remove_from_parent(&self, tree: &mut Tree, path: &str) {
        let name = self.key(&tspath::get_base_file_name(path));
        if let Some(parent) = tree.dirs.get_mut(&self.key(&tspath::get_directory_path(path))) {
            parent.files.remove(&name);
            parent.dirs.remove(&name);
        }
    }

    fn remove_dir(&self, tree: &mut Tree, dir: &Dir) {
        for name in dir.files.values() {
            tree.files.remove(&self.key(&tspath::combine_paths(&dir.path, &[name])));
        }
        for name in dir.dirs.values() {
            let key = self.key(&tspath::combine_paths(&dir.path, &[name]));
            if let Some(child) = tree.dirs.remove(&key) {
                self.remove_dir(tree, &child);
            }
        }
    }
}

impl FS for MemFs {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.case_sensitive
    }

    fn file_exists(&self, path: &str) -> bool {
        self.read_tree().files.contains_key(&self.key(path))
    }

    fn read_file(&self, path: &str) -> Option<String> {
        let tree = self.read_tree();
        let file = tree.files.get(&self.key(path))?;
        Some(tsrs_core::utf8::from_utf8_lossy(&file.content).into_owned())
    }

    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.write(path, data.as_bytes().to_vec())
    }

    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        let mut content = self.read(path).unwrap_or_default();
        content.extend_from_slice(data.as_bytes());
        self.write(path, content)
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        let mut tree = self.write_tree();
        let key = self.key(path);
        if let Some(file) = tree.files.remove(&key) {
            self.remove_from_parent(&mut tree, &file.path);
        } else if let Some(dir) = tree.dirs.remove(&key) {
            self.remove_dir(&mut tree, &dir);
            self.remove_from_parent(&mut tree, &dir.path);
        }
        Ok(())
    }

    fn chtimes(&self, path: &str, _a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        let mut tree = self.write_tree();
        let key = self.key(path);
        if let Some(file) = tree.files.get_mut(&key) {
            file.mod_time = m_time;
        } else if !tree.dirs.contains_key(&key) {
            return Err(format!("chtimes {path}: file does not exist"));
        }
        Ok(())
    }

    fn directory_exists(&self, path: &str) -> bool {
        self.read_tree().dirs.contains_key(&self.key(path))
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        let mut entries = Entries { symlinks: Some(FxHashSet::default()), ..Entries::default() };
        if let Some(dir) = self.read_tree().dirs.get(&self.key(path)) {
            entries.files = dir.files.values().cloned().collect();
            entries.directories = dir.dirs.values().cloned().collect();
            entries.files.sort_unstable();
            entries.directories.sort_unstable();
        }
        entries
    }

    fn stat(&self, path: &str) -> Option<FileInfo> {
        let tree = self.read_tree();
        let key = self.key(path);
        if let Some(file) = tree.files.get(&key) {
            return Some(FileInfo {
                name: tspath::get_base_file_name(&file.path),
                size: file.content.len() as i64,
                mode: FileMode::None,
                mod_time: Some(file.mod_time),
            });
        }
        tree.dirs.get(&key).map(|dir| FileInfo {
            name: tspath::get_base_file_name(&dir.path),
            size: 0,
            mode: FileMode::Dir,
            mod_time: None,
        })
    }

    fn realpath(&self, path: &str) -> String {
        let tree = self.read_tree();
        let key = self.key(path);
        let file = tree.files.get(&key).map(|file| &file.path);
        file.or_else(|| tree.dirs.get(&key).map(|dir| &dir.path))
            .map_or_else(|| path.to_string(), Clone::clone)
    }
}
