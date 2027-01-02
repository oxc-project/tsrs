mod astnav {
    pub mod tokens_test;
}
mod autoimport {
    mod aliasresolver_crash_test;
    mod index_test;
    mod util_test;
}
mod change {
    mod trackerimpl_test;
}
mod completions_smoke_test;
mod file_rename_test;
mod findallreferences_test;
mod format {
    mod api_test;
    mod comment_test;
    mod format_test;
    mod indent_getindentation_test;
    mod indent_test;
    mod oracle_test;
}
mod ls_smoke_test;
mod lsconv {
    mod converters_test;
    mod linemap_test;
}
mod lsutil {
    mod userpreferences_test;
    mod utilities_test;
}
mod refs_smoke_test;
mod string_completions_test;

mod concurrent_test;
