mod bundled {
    mod bundled_test;
}
mod cachedvfs {
    mod cachedvfs_test;
}
mod isolated;
mod internal {
    mod internal_test;
}
mod osvfs {
    mod os_test;
    mod realpath_test;
    #[cfg(windows)]
    mod realpath_windows_test;
}
mod vfsmatch {
    mod prefetch_test;
    mod readlimit_test;
    mod vfsmatch_test;
}
mod vfstest {
    mod vfstest_test;
}
mod walkdir_test;
