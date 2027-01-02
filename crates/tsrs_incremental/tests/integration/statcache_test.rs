// Unit and adversarial soundness tests for `tsrs_incremental::statcache`.

use std::fs::{self, File, FileTimes};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tsrs_compiler::{ProgramOptions, new_compiler_host, new_program};
use tsrs_core::context::Context;
use tsrs_core::tspath;
use tsrs_incremental::statcache::{
    DirListingSnapshot, RACY_WINDOW_SECS, SnapshotClock, StatCache, StatDiff, StatRecordingFS,
    compute_cli_options_hash, probe_entry_stat, prune_stat_cache_dir,
    resolve_default_stat_cache_dir,
};
use tsrs_tsoptions::{ParseConfigHost, ParsedCommandLine};
use tsrs_vfs::FS;
use xxhash_rust::xxh3::{xxh3_64, xxh3_128};

fn scratch_dir(name: &str) -> PathBuf {
    let base = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("tsrs-statcache-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let dir = base.join("proj");
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct OsFsWrapper(&'static dyn FS);

impl FS for OsFsWrapper {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.0.use_case_sensitive_file_names()
    }
    fn file_exists(&self, path: &str) -> bool {
        self.0.file_exists(path)
    }
    fn read_file(&self, path: &str) -> Option<String> {
        self.0.read_file(path)
    }
    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.0.write_file(path, data)
    }
    fn remove(&self, path: &str) -> Result<(), String> {
        self.0.remove(path)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.0.directory_exists(path)
    }
    fn get_accessible_entries(&self, path: &str) -> tsrs_vfs::Entries {
        self.0.get_accessible_entries(path)
    }
    fn stat(&self, path: &str) -> Option<tsrs_vfs::FileInfo> {
        self.0.stat(path)
    }
    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.0.append_file(path, data)
    }
    fn chtimes(&self, path: &str, atime: SystemTime, mtime: SystemTime) -> Result<(), String> {
        self.0.chtimes(path, atime, mtime)
    }
    fn realpath(&self, path: &str) -> String {
        self.0.realpath(path)
    }
}

struct ConfigHost {
    fs: Arc<dyn FS>,
    cwd: String,
}

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
}

const DEFAULT_LIB: &str = "/lib";

fn load_config_and_program(
    dir: &std::path::Path,
) -> (
    tsrs_core::P<ParsedCommandLine>,
    &'static tsrs_compiler::Program,
    Arc<StatRecordingFS<Arc<dyn FS>>>,
    Arc<dyn FS>,
) {
    let base: Arc<dyn FS> = Arc::new(OsFsWrapper(tsrs_vfs::osvfs::fs()));
    let bi_path = dir.join("tsconfig.tsbuildinfo");
    let rec = Arc::new(StatRecordingFS::new(Arc::clone(&base), &[bi_path.as_path()]));
    let fs: Arc<dyn FS> = Arc::clone(&rec) as Arc<dyn FS>;
    let cwd = dir.to_str().unwrap().replace('\\', "/");
    let config_path = tspath::combine_paths(&cwd, &["tsconfig.json"]);
    let config_host = ConfigHost { fs: Arc::clone(&fs), cwd: cwd.clone() };
    let (config, errors) = tsrs_tsoptions::get_parsed_command_line_of_config_file(
        &config_path,
        None,
        None,
        &config_host,
        None,
    );
    assert!(errors.is_empty(), "config errors: {errors:?}");
    let config = tsrs_core::P::new(config.expect("valid tsconfig"));
    let host = new_compiler_host(&cwd, Arc::clone(&fs), DEFAULT_LIB, None, None, None);
    let mut opts = ProgramOptions::new(config, host);
    opts.single_threaded = tsrs_core::Tristate::True;
    let program = new_program(&Context::background(), opts).expect("program");
    (config, program, rec, base)
}

fn write_project(dir: &std::path::Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"noLib":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","types":[]},"include":["src"]}"#,
    )
    .unwrap();
    fs::write(
        dir.join("node_modules/pkg/package.json"),
        r#"{"name":"pkg","types":"./index.d.ts"}"#,
    )
    .unwrap();
    fs::write(
        dir.join("node_modules/pkg/index.d.ts"),
        "export declare function greet(name: string): string;\n",
    )
    .unwrap();
    fs::write(dir.join("src/b.ts"), "export const answer: number = 42;\n").unwrap();
    fs::write(
        dir.join("src/a.ts"),
        "import { answer } from './b';\nimport { greet } from 'pkg';\nexport const msg = greet(answer ? 'a' : 'b');\n",
    )
    .unwrap();
}

#[test]
fn stat_cache_encode_decode_corruption_and_malformed_lengths() {
    let dir = scratch_dir("encode-decode");
    write_project(&dir);
    let (config, program, rec, _fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"test"}"#;
    let clock = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let mut cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        clock,
        options_hash,
        true,
    )
    .expect("stat cache built");
    cache.set_cli_result(build_info, 0, b"sample diagnostic\n".to_vec());

    let encoded = cache.encode();
    let decoded = StatCache::decode(&encoded, build_info).expect("valid decode");
    assert_eq!(cache.files, decoded.files);
    assert_eq!(cache.aux_files, decoded.aux_files);
    assert_eq!(cache.watched_dirs, decoded.watched_dirs);
    assert_eq!(cache.missing_paths, decoded.missing_paths);
    assert_eq!(cache.cached_exit_status, decoded.cached_exit_status);
    assert_eq!(cache.cached_output, decoded.cached_output);

    // Wrong build_info text rejects the cache.
    assert!(StatCache::decode(&encoded, r#"{"version":"other"}"#).is_none());

    // Any single-bit flip fails checksum verification.
    let mut tampered = encoded.clone();
    let mid = tampered.len() / 2;
    tampered[mid] ^= 0x01;
    assert!(StatCache::decode(&tampered, build_info).is_none());

    // Truncated payload rejects cleanly.
    assert!(StatCache::decode(&encoded[..encoded.len() - 1], build_info).is_none());

    // Crafted valid magic + valid checksum with huge claimed vector length must return `None`
    // cleanly without panicking or attempting huge allocations.
    let mut malicious = Vec::new();
    malicious.extend_from_slice(b"tsrstat4");
    malicious.extend_from_slice(&[0u8; 8]); // checksum placeholder
    malicious.extend_from_slice(&xxh3_128(build_info.as_bytes()).to_le_bytes());
    malicious.push(0); // cwd len 0
    malicious.push(0); // default_lib_path len 0
    malicious.push(1); // case_sensitive
    malicious.extend_from_slice(&0u128.to_le_bytes()); // options_hash
    malicious.extend_from_slice(&0u128.to_le_bytes()); // root_files_hash
    // varint for u64::MAX as `config_len`!
    malicious.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]);
    let csum = xxh3_64(&malicious[16..]);
    malicious[8..16].copy_from_slice(&csum.to_le_bytes());
    assert!(StatCache::decode(&malicious, build_info).is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_racy_clean_guard_and_epoch_zero_mtime() {
    let dir = scratch_dir("racy-guard");
    write_project(&dir);
    // Set `src/b.ts` mtime to exact Unix epoch (0): must NOT be treated as sentinel-invalid.
    File::options()
        .write(true)
        .open(dir.join("src/b.ts"))
        .unwrap()
        .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
        .unwrap();

    let (config, program, rec, fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"racy"}"#;
    let clock = SnapshotClock::now();
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        clock,
        options_hash,
        true,
    )
    .expect("stat cache built");

    // Non-bundled file written within the racy window must NOT carry a trusted stat.
    let a_entry = cache.files.iter().find(|f| f.file_name.ends_with("/src/a.ts")).unwrap();
    assert!(
        a_entry.stat.is_none(),
        "file written within RACY_WINDOW_SECS ({RACY_WINDOW_SECS}s) must have stat=None"
    );

    // Epoch-0 file's mtime_secs is 0 (strictly older than future cutoff; only ctime is recent on Unix).
    let b_stat = probe_entry_stat(dir.join("src/b.ts").to_str().unwrap()).unwrap();
    assert_eq!(b_stat.file.unwrap().mtime_secs, 0);
    assert!(b_stat.is_clean_before(i64::MAX / 2, 0));

    // Even if environment entries are cleared, any file with `stat = None` must be reported dirty.
    let mut forced = cache.clone();
    forced.aux_files.clear();
    forced.watched_dirs.clear();
    forced.entry_listed_dirs.clear();
    forced.missing_paths.clear();
    forced.symlink_dirs.clear();
    let diff = forced.validate_and_diff(
        config.get(),
        &*fs,
        dir.to_str().unwrap(),
        DEFAULT_LIB,
        options_hash,
        true,
    );
    match diff {
        StatDiff::Valid { dirty } => {
            let a_idx =
                forced.files.iter().position(|f| f.file_name.ends_with("/src/a.ts")).unwrap();
            assert!(dirty.contains(&a_idx), "racy file must be marked dirty for content hashing");
        }
        StatDiff::Invalid => panic!("expected Valid diff with dirty racy files"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_read_time_capture_detects_mid_run_swap_and_output_dir_listing() {
    let dir = scratch_dir("read-time-and-output-dir");
    write_project(&dir);
    let (config, program, rec, fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"rt"}"#;
    let future_clock = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);

    // Swap `src/b.ts` AFTER `load_config_and_program` read it (simulating a mid-run swap before
    // `StatCache::build_from_program` runs!).
    let b_path = dir.join("src/b.ts");
    let old_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let staged = dir.join("staged_b.ts");
    fs::write(&staged, "export const answer: string = \"\";\n").unwrap();
    File::options()
        .write(true)
        .open(&staged)
        .unwrap()
        .set_times(FileTimes::new().set_modified(old_mtime))
        .unwrap();
    fs::rename(&staged, &b_path).unwrap();

    // Build `StatCache` AFTER the swap: it must keep the read-time stat recorded before the swap!
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        future_clock,
        options_hash,
        true,
    )
    .expect("stat cache built");
    let b_idx = cache.files.iter().position(|f| f.file_name.ends_with("/src/b.ts")).unwrap();
    match cache.validate_and_diff(
        config.get(),
        &*fs,
        dir.to_str().unwrap(),
        DEFAULT_LIB,
        options_hash,
        true,
    ) {
        StatDiff::Invalid => {}
        StatDiff::Valid { dirty } => {
            assert!(dirty.contains(&b_idx), "mid-run swap must mark src/b.ts dirty");
        }
    }

    // Verify `DirListingSnapshot` ignores `.tsbuildinfo` writes while catching new sibling files.
    let snap =
        DirListingSnapshot::capture(dir.to_str().unwrap(), vec!["tsconfig.tsbuildinfo".to_owned()])
            .expect("dir listing snapshot");
    fs::write(dir.join("tsconfig.tsbuildinfo"), "{}").unwrap();
    assert!(snap.matches_disk(), "writing ignored .tsbuildinfo must not invalidate dir snapshot");
    fs::write(dir.join("unexpected.ts"), "export const x = 1;\n").unwrap();
    assert!(!snap.matches_disk(), "creating new non-cache file must invalidate dir snapshot");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_detects_same_size_mtime_bump_backdated_mtime_delete_recreate_and_config_changes() {
    let dir = scratch_dir("mutations");
    write_project(&dir);
    let (config, program, rec, fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"mut"}"#;
    let future_cutoff = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("stat cache built");

    let cwd = dir.to_str().unwrap();
    let lib = DEFAULT_LIB;
    let b_idx = cache.files.iter().position(|f| f.file_name.ends_with("/src/b.ts")).unwrap();
    let b_path = dir.join("src/b.ts");

    // 1. Unchanged -> zero dirty files!
    match cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true) {
        StatDiff::Valid { dirty } => assert!(dirty.is_empty(), "expected 0 dirty, got {dirty:?}"),
        StatDiff::Invalid => panic!("unchanged project must validate"),
    }

    // 2. Same-size edit with bumped mtime -> b.ts dirty.
    let orig_text = fs::read_to_string(&b_path).unwrap();
    let orig_mtime = fs::metadata(&b_path).unwrap().modified().unwrap();
    let same_size_edit = orig_text.replace("42", "99");
    assert_eq!(orig_text.len(), same_size_edit.len());
    fs::write(&b_path, &same_size_edit).unwrap();
    let bumped = orig_mtime + Duration::from_secs(5);
    File::options()
        .write(true)
        .open(&b_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(bumped))
        .unwrap();
    match cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true) {
        StatDiff::Valid { dirty } => assert_eq!(dirty, vec![b_idx]),
        StatDiff::Invalid => {} // Invalid (e.g. parent dir changed) is also sound.
    }

    // 3. Same-size edit with restored original mtime (Unix ctime catches it!).
    #[cfg(unix)]
    {
        File::options()
            .write(true)
            .open(&b_path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(orig_mtime))
            .unwrap();
        match cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true) {
            StatDiff::Valid { dirty } => {
                assert_eq!(dirty, vec![b_idx], "ctime must catch backdated mtime");
            }
            StatDiff::Invalid => {}
        }
    }

    // 4. Delete and recreate at the same path with identical content & restored mtime.
    fs::remove_file(&b_path).unwrap();
    fs::write(&b_path, &orig_text).unwrap();
    File::options()
        .write(true)
        .open(&b_path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(orig_mtime))
        .unwrap();
    #[cfg(unix)]
    match cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true) {
        StatDiff::Valid { dirty } => {
            assert!(dirty.contains(&b_idx), "ino/ctime must catch delete+recreate");
        }
        StatDiff::Invalid => {}
    }

    // 5. `package.json` edit invalidates the environment.
    fs::write(
        dir.join("node_modules/pkg/package.json"),
        r#"{"name":"pkg","types":"./other.d.ts"}"#,
    )
    .unwrap();
    assert!(matches!(
        cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true),
        StatDiff::Invalid
    ));

    // 6. `tsconfig.json` edit invalidates the environment.
    fs::write(
        dir.join("node_modules/pkg/package.json"),
        r#"{"name":"pkg","types":"./index.d.ts"}"#,
    )
    .unwrap();
    fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":false,"noEmit":true,"incremental":true,"noLib":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","types":[]},"include":["src"]}"#,
    )
    .unwrap();
    assert!(matches!(
        cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true),
        StatDiff::Invalid
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn stat_cache_detects_symlink_file_and_directory_retargets() {
    use std::os::unix::fs::symlink;

    let dir = scratch_dir("symlinks");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("targets")).unwrap();
    fs::create_dir_all(dir.join("pkgs/v1")).unwrap();
    fs::create_dir_all(dir.join("pkgs/v2")).unwrap();
    fs::create_dir_all(dir.join("node_modules")).unwrap();

    let fixed_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let write_fixed = |path: PathBuf, content: &str| {
        fs::write(&path, content).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(fixed_mtime))
            .unwrap();
    };

    write_fixed(dir.join("targets/v1.ts"), "export const val: number = 11;\n");
    write_fixed(dir.join("targets/v2.ts"), "export const val: string = \"\";\n");
    assert_eq!(
        fs::metadata(dir.join("targets/v1.ts")).unwrap().len(),
        fs::metadata(dir.join("targets/v2.ts")).unwrap().len()
    );
    symlink(dir.join("targets/v1.ts"), dir.join("src/link.ts")).unwrap();

    write_fixed(dir.join("pkgs/v1/package.json"), r#"{"name":"sympkg","types":"./index.d.ts"}"#);
    write_fixed(dir.join("pkgs/v1/index.d.ts"), "export declare const dep: number;\n");
    write_fixed(dir.join("pkgs/v2/package.json"), r#"{"name":"sympkg","types":"./index.d.ts"}"#);
    write_fixed(dir.join("pkgs/v2/index.d.ts"), "export declare const dep: string;\n");
    symlink(dir.join("pkgs/v1"), dir.join("node_modules/sympkg")).unwrap();

    fs::write(
        dir.join("src/main.ts"),
        "import { val } from './link';\nimport { dep } from 'sympkg';\nexport const x = [val, dep];\n",
    )
    .unwrap();
    fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"noLib":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","types":[]},"include":["src"]}"#,
    )
    .unwrap();

    let (config, program, rec, fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"sym"}"#;
    let future_cutoff = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("stat cache built");

    let cwd = dir.to_str().unwrap();
    let lib = DEFAULT_LIB;

    // Symlink entry records link lstat, readlink hash, and target stat.
    let link_stat = probe_entry_stat(dir.join("src/link.ts").to_str().unwrap()).unwrap();
    assert!(link_stat.link.is_some());
    assert_ne!(link_stat.link_target_hash, 0);

    // 1. Retarget file symlink to same-size, same-mtime file -> must invalidate or flag dirty!
    fs::remove_file(dir.join("src/link.ts")).unwrap();
    symlink(dir.join("targets/v2.ts"), dir.join("src/link.ts")).unwrap();
    match cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true) {
        StatDiff::Valid { dirty } => {
            assert!(!dirty.is_empty(), "retargeted file symlink must be flagged dirty");
        }
        StatDiff::Invalid => {}
    }

    // 2. Restore file symlink, then retarget symlinked package directory -> must invalidate!
    fs::remove_file(dir.join("src/link.ts")).unwrap();
    symlink(dir.join("targets/v1.ts"), dir.join("src/link.ts")).unwrap();
    fs::remove_file(dir.join("node_modules/sympkg")).unwrap();
    symlink(dir.join("pkgs/v2"), dir.join("node_modules/sympkg")).unwrap();
    assert!(
        matches!(
            cache.validate_and_diff(config.get(), &*fs, cwd, lib, options_hash, true),
            StatDiff::Invalid
        ),
        "retargeted symlinked directory must invalidate stat cache"
    );

    // 3. Trailing slash on symlinked directory must produce identical `EntryStat` to bare path
    //    (POSIX `lstat("link/")` follows the link, whereas `probe_entry_stat` normalizes first).
    let sym_dir = dir.join("node_modules/sympkg");
    let bare = probe_entry_stat(sym_dir.to_str().unwrap()).unwrap();
    let trailed = probe_entry_stat(&format!("{}/", sym_dir.to_str().unwrap())).unwrap();
    assert_eq!(bare, trailed, "trailing slash must not alter symlink EntryStat");
    assert!(bare.link.is_some());
    assert!(bare.file.unwrap().is_dir);

    // 4. Dangling symlinks record `file: None, link: Some(...)`, stay valid while dangling, and
    //    invalidate as soon as their target is created.
    let missing_target = dir.join("targets/eventually.ts");
    let dangling = dir.join("src/dangling.ts");
    symlink(&missing_target, &dangling).unwrap();
    let d1 = probe_entry_stat(dangling.to_str().unwrap()).unwrap();
    assert!(d1.file.is_none(), "dangling symlink must record target as None");
    assert!(d1.link.is_some(), "dangling symlink must record link lstat");
    assert_eq!(
        d1,
        probe_entry_stat(dangling.to_str().unwrap()).unwrap(),
        "unchanged dangling symlink must match itself"
    );
    fs::write(&missing_target, "export const nowExists = 1;\n").unwrap();
    let d2 = probe_entry_stat(dangling.to_str().unwrap()).unwrap();
    assert!(d2.file.is_some(), "resolved symlink must now record target stat");
    assert_ne!(d1, d2, "creating target of a dangling symlink must invalidate its EntryStat");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_handles_directory_import_probed_via_file_exists() {
    let dir = scratch_dir("dir-import-probe");
    fs::create_dir_all(dir.join("src/sub")).unwrap();
    fs::write(dir.join("src/sub/index.ts"), "export const v: number = 1;\n").unwrap();
    fs::write(dir.join("src/main.ts"), "import { v } from './sub';\nexport const out = v;\n")
        .unwrap();
    fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"noLib":true,"module":"preserve","moduleResolution":"bundler","target":"es2022","types":[]},"include":["src"]}"#,
    )
    .unwrap();

    let (config, program, rec, fs) = load_config_and_program(&dir);
    let build_info = r#"{"version":"dir-probe"}"#;
    let future_cutoff = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("file_exists returning false on existing directory ./sub must not abort StatCache");
    let diff = cache.validate_and_diff(
        config.get(),
        &*fs,
        dir.to_str().unwrap(),
        DEFAULT_LIB,
        options_hash,
        true,
    );
    assert_eq!(diff, StatDiff::Valid { dirty: Vec::new() });
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_verified_reuse_content_hash_pruning_and_sidecar_prune() {
    let dir = scratch_dir("reuse-and-prune");
    write_project(&dir);
    // Use an explicit `files` list + an imported helper so we can drop an imported file AND a deep
    // absent import via an in-place edit of `src/a.ts` (without changing `src/` directory mtime).
    fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"noLib":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","types":[]},"files":["src/a.ts"]}"#,
    )
    .unwrap();
    fs::write(dir.join("src/unused_dep.ts"), "export const dep = 1;\n").unwrap();
    fs::write(
        dir.join("src/a.ts"),
        "import { answer } from './b';\nimport { dep } from './unused_dep';\n// @ts-ignore\nimport { ghost } from './absent/deep/nested/mod';\nexport const doubled = answer * 2 + dep;\nvoid ghost;\n",
    )
    .unwrap();

    let (config1, program1, rec1, fs1) = load_config_and_program(&dir);
    let build_info = r#"{"version":"reuse"}"#;
    let future_cutoff = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config1.compiler_options().unwrap(), false, false);
    let cache1 = StatCache::build_from_program(
        program1,
        config1.get(),
        &rec1,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("first stat cache built");

    // Stored content_hash must match exact file contents without needing `.tsbuildinfo` JSON.
    let b_idx = cache1.files.iter().position(|f| f.file_name.ends_with("/src/b.ts")).unwrap();
    assert_eq!(cache1.content_matches(b_idx, "export const answer: number = 42;\n"), Some(true));
    assert_eq!(cache1.content_matches(b_idx, "export const answer: string = '';\n"), Some(false));

    // Edit `src/a.ts` in-place to drop both `./unused_dep` and the deep absent import.
    fs::write(
        dir.join("src/a.ts"),
        "import { answer } from './b';\nexport const doubled = answer * 2;\n",
    )
    .unwrap();

    let cwd = dir.to_str().unwrap().replace('\\', "/");
    let StatDiff::Valid { dirty } =
        cache1.validate_and_diff(config1.get(), &*fs1, &cwd, DEFAULT_LIB, options_hash, true)
    else {
        panic!("in-place edit of src/a.ts must produce StatDiff::Valid");
    };
    let a_idx = cache1.files.iter().position(|f| f.file_name.ends_with("/src/a.ts")).unwrap();
    assert_eq!(dirty, vec![a_idx]);
    let reuse = cache1.build_verified_reuse(&dirty);

    // Load again using `StatRecordingFS::new_with_reuse`!
    let base2: Arc<dyn FS> = Arc::new(OsFsWrapper(tsrs_vfs::osvfs::fs()));
    let bi_path = dir.join("tsconfig.tsbuildinfo");
    let rec2 = Arc::new(StatRecordingFS::new_with_reuse(
        Arc::clone(&base2),
        &[bi_path.as_path()],
        Some(reuse),
    ));
    let fs2: Arc<dyn FS> = Arc::clone(&rec2) as Arc<dyn FS>;
    let config_path = tspath::combine_paths(&cwd, &["tsconfig.json"]);
    let config_host = ConfigHost { fs: Arc::clone(&fs2), cwd: cwd.clone() };
    let (config2, errors2) = tsrs_tsoptions::get_parsed_command_line_of_config_file(
        &config_path,
        None,
        None,
        &config_host,
        None,
    );
    assert!(errors2.is_empty(), "config errors: {errors2:?}");
    let config2 = tsrs_core::P::new(config2.expect("valid tsconfig"));
    let host2 = new_compiler_host(&cwd, Arc::clone(&fs2), DEFAULT_LIB, None, None, None);
    let mut opts2 = ProgramOptions::new(config2, host2);
    opts2.single_threaded = tsrs_core::Tristate::True;
    let program2 = new_program(&Context::background(), opts2).expect("program");
    let cache2 = StatCache::build_from_program(
        program2,
        config2.get(),
        &rec2,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("reused stat cache built");

    // Dropped file and unreferenced missing prefix must be pruned from `cache2`.
    assert!(
        !cache2.files.iter().any(|f| f.file_name.ends_with("unused_dep.ts")),
        "unreferenced file from previous run must be pruned"
    );
    assert!(
        !cache2.missing_paths.iter().any(|p| p.contains("absent")),
        "unreferenced missing prefix must be pruned: {:?}",
        cache2.missing_paths
    );
    // Reused `src/b.ts` must keep its verified stat and validate cleanly.
    assert_eq!(
        cache2.validate_and_diff(config2.get(), &*fs1, &cwd, DEFAULT_LIB, options_hash, true),
        StatDiff::Valid { dirty: Vec::new() },
        "aux={:?}\nwatched={:?}\nsym={:?}\nmissing={:?}\nlisted={:?}",
        cache2.aux_files,
        cache2.watched_dirs,
        cache2.symlink_dirs,
        cache2.missing_paths,
        cache2.entry_listed_dirs,
    );

    // Opportunistic sidecar pruning removes expired files, stale `.tmp`, and enforces `max_files`.
    let prune_dir = dir.join("sidecars");
    fs::create_dir_all(&prune_dir).unwrap();
    let old_time = SystemTime::now() - Duration::from_hours(20 * 24);
    let write_with_time = |name: &str, t: SystemTime| {
        let p = prune_dir.join(name);
        fs::write(&p, b"x").unwrap();
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_times(FileTimes::new().set_modified(t))
            .unwrap();
        p
    };
    let expired = write_with_time("expired.statcache", old_time);
    let stale_tmp = write_with_time("stale.statcache.1.tmp", old_time);
    let fresh1 = write_with_time("fresh1.statcache", SystemTime::now() - Duration::from_secs(30));
    let fresh2 = write_with_time("fresh2.statcache", SystemTime::now() - Duration::from_secs(20));
    let fresh3 = write_with_time("fresh3.statcache", SystemTime::now() - Duration::from_secs(10));
    let keep = write_with_time("keep.statcache", SystemTime::now());
    prune_stat_cache_dir(&prune_dir, &keep, Duration::from_hours(14 * 24), 3);
    assert!(!expired.exists(), "expired sidecar should be pruned");
    assert!(!stale_tmp.exists(), "stale tmp file should be pruned");
    assert!(!fresh1.exists(), "oldest excess sidecar should be pruned");
    assert!(fresh2.exists(), "second newest sidecar should remain");
    assert!(fresh3.exists(), "newest other sidecar should remain");
    assert!(keep.exists(), "kept sidecar must remain");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stat_cache_relative_xdg_ignored_disagreeing_reads_drop_hash_and_moved_folder_aborts() {
    use std::ffi::OsStr;

    // 1. XDG Base Directory Specification: relative `XDG_CACHE_HOME` must be ignored.
    let abs_home = std::env::temp_dir().join("tsrs-xdg-home-probe");
    let abs_xdg = std::env::temp_dir().join("tsrs-xdg-abs-probe");
    let from_rel = resolve_default_stat_cache_dir(
        Some(OsStr::new("relative/cache")),
        Some(abs_home.as_os_str()),
        Some(abs_home.as_os_str()),
    );
    assert!(
        from_rel.is_absolute() && !from_rel.ends_with("relative/cache/tsrs/statcache"),
        "relative XDG_CACHE_HOME must be ignored, got {from_rel:?}"
    );
    let from_abs = resolve_default_stat_cache_dir(
        Some(abs_xdg.as_os_str()),
        Some(abs_home.as_os_str()),
        Some(abs_home.as_os_str()),
    );
    assert_eq!(from_abs, abs_xdg.join("tsrs").join("statcache"));

    // 2. Two disagreeing reads of the same file must drop both `stat` and `content_hash` so
    //    subsequent runs never trust a stale content hash without checking `.tsbuildinfo`.
    let dir = scratch_dir("disagreeing-reads-and-aba");
    write_project(&dir);
    let (config, program, rec, _fs) = load_config_and_program(&dir);
    let b_path = dir.join("src/b.ts");
    let b_str = b_path.to_str().unwrap().replace('\\', "/");
    let edited_b = "export const answer: string = '';\n";
    fs::write(&b_path, edited_b).unwrap();
    // Simulate a second project reading `src/b.ts` through the same `StatRecordingFS` after save.
    assert_eq!(rec.read_file(&b_str).as_deref(), Some(edited_b));
    let build_info = r#"{"version":"disagree"}"#;
    let future_cutoff = SnapshotClock::from_unix_secs(i64::MAX / 2, 0);
    let options_hash = compute_cli_options_hash(&config.compiler_options().unwrap(), false, false);
    let cache = StatCache::build_from_program(
        program,
        config.get(),
        &rec,
        build_info,
        future_cutoff,
        options_hash,
        true,
    )
    .expect("stat cache built");
    let b_idx = cache.files.iter().position(|f| f.file_name.ends_with("/src/b.ts")).unwrap();
    assert!(cache.files[b_idx].stat.is_none(), "disagreeing reads must clear stat");
    assert!(cache.files[b_idx].content_hash.is_none(), "disagreeing reads must clear content_hash");
    assert_eq!(cache.content_matches(b_idx, edited_b), None);

    // 3. Moved-folder-and-restored (ABA) during a `VerifiedReuse` load must not cache a poisoned
    //    negative probe: a previously existing file missing mid-run is not in `known_missing`, so
    //    it is recorded in `missing_probes` and rejected once the folder is moved back.
    let aba_dir = scratch_dir("aba-unit");
    fs::create_dir_all(aba_dir.join("vendor/packages/lib/src")).unwrap();
    fs::create_dir_all(aba_dir.join("src")).unwrap();
    fs::write(aba_dir.join("vendor/packages/lib/package.json"), r#"{"name":"lib"}"#).unwrap();
    fs::write(aba_dir.join("vendor/packages/lib/src/dep.ts"), "export const v: string = '';\n")
        .unwrap();
    fs::write(aba_dir.join("src/dep.ts"), "export const v: number = 1;\n").unwrap();
    fs::write(aba_dir.join("src/e.ts"), "export const e = 1;\n").unwrap();
    fs::write(
        aba_dir.join("src/main.ts"),
        "import { v } from '@/dep';\nexport const n: number = v;\n",
    )
    .unwrap();
    fs::write(
        aba_dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"incremental":true,"noLib":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","types":[],"paths":{"@/*":["./vendor/packages/lib/src/*","./src/*"]}},"include":["src"]}"#,
    )
    .unwrap();

    let (cfg1, prog1, rec1, fs1) = load_config_and_program(&aba_dir);
    let opts_h = compute_cli_options_hash(&cfg1.compiler_options().unwrap(), false, false);
    let cache1 = StatCache::build_from_program(
        prog1,
        cfg1.get(),
        &rec1,
        build_info,
        future_cutoff,
        opts_h,
        true,
    )
    .expect("aba initial cache");

    // In-place edit of unrelated `src/e.ts` so `validate_and_diff` produces `VerifiedReuse`.
    fs::write(aba_dir.join("src/e.ts"), "export const e = 2;\n").unwrap();
    let aba_cwd = aba_dir.to_str().unwrap().replace('\\', "/");
    let StatDiff::Valid { dirty } =
        cache1.validate_and_diff(cfg1.get(), &*fs1, &aba_cwd, DEFAULT_LIB, opts_h, true)
    else {
        panic!("expected Valid diff for in-place edit");
    };
    let reuse = cache1.build_verified_reuse(&dirty);

    // Move `vendor/packages` away during load, run `Program` with `VerifiedReuse`, then move back.
    fs::rename(aba_dir.join("vendor/packages"), aba_dir.join("vendor/moved")).unwrap();
    let base2: Arc<dyn FS> = Arc::new(OsFsWrapper(tsrs_vfs::osvfs::fs()));
    let rec2 = Arc::new(StatRecordingFS::new_with_reuse(Arc::clone(&base2), &[], Some(reuse)));
    let fs2: Arc<dyn FS> = Arc::clone(&rec2) as Arc<dyn FS>;
    let cfg_path = tspath::combine_paths(&aba_cwd, &["tsconfig.json"]);
    let cfg_host = ConfigHost { fs: Arc::clone(&fs2), cwd: aba_cwd.clone() };
    let (cfg2, errs2) = tsrs_tsoptions::get_parsed_command_line_of_config_file(
        &cfg_path, None, None, &cfg_host, None,
    );
    assert!(errs2.is_empty(), "config errors: {errs2:?}");
    let cfg2 = tsrs_core::P::new(cfg2.unwrap());
    let host2 = new_compiler_host(&aba_cwd, Arc::clone(&fs2), DEFAULT_LIB, None, None, None);
    let mut opts2 = ProgramOptions::new(cfg2, host2);
    opts2.single_threaded = tsrs_core::Tristate::True;
    let prog2 = new_program(&Context::background(), opts2).unwrap();
    fs::rename(aba_dir.join("vendor/moved"), aba_dir.join("vendor/packages")).unwrap();

    // `vendor/packages/lib/src/dep.ts` was missing during `prog2` but exists again now: must
    // refuse to build a poisoned `StatCache`!
    assert!(
        StatCache::build_from_program(
            prog2,
            cfg2.get(),
            &rec2,
            build_info,
            future_cutoff,
            opts_h,
            true,
        )
        .is_none(),
        "ABA folder move during VerifiedReuse load must refuse caching"
    );

    let _ = fs::remove_dir_all(dir.parent().unwrap());
    let _ = fs::remove_dir_all(aba_dir.parent().unwrap());
}
