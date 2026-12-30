use tsrs_core::memsplit;

#[test]
fn process_counters_report_live_memory() {
    if !crate::isolated::in_child("memsplit_test::process_counters_report_live_memory") {
        return;
    }
    assert!(memsplit::process_memory() > 0);
    let rss = memsplit::resident_bytes();
    assert!(rss > 0);
    assert!(rss.is_multiple_of(1024));
}

#[cfg(target_os = "linux")]
#[test]
fn a_worker_can_sample_its_own_stack() {
    if !crate::isolated::in_child("memsplit_test::a_worker_can_sample_its_own_stack") {
        return;
    }
    let bytes = std::thread::spawn(memsplit::own_stack_resident)
        .join()
        .unwrap()
        .expect("missing stack mapping");
    assert!(bytes > 0);
    assert!(bytes.is_multiple_of(memsplit::page_size()));
}
