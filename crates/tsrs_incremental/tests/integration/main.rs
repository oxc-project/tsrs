mod affectedfileshandler_test;
mod build_identity_test;
mod buildinfo_contentmapper_test;
mod buildinfo_test;
mod emitfileshandler_test;
mod isolated;
mod merged_interface;
mod programtosnapshot_test;
mod referencemap_test;
mod signatures_test;
mod snapshot_test;
mod source_commit_test;

// Names a tsrs commit for this test program, as an executable does: a program that names none reuses no build info. Every
// test that reads or writes build info calls this first, because the first reader fixes the version for the process.
fn name_source_commit() {
    assert!(
        tsrs_incremental::set_source_commit(&"0".repeat(40)),
        "another test read the tsrs version before calling name_source_commit"
    );
}
