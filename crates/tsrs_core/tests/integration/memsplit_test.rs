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

/// Sampling never reads arena contents and excludes partial pages.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn samples_whole_pages_in_live_ranges() {
    let page = memsplit::page_size();
    let bytes = std::hint::black_box(vec![0xa5; 512 * page]);
    let first = bytes.as_ptr().addr().next_multiple_of(page);
    assert_eq!(memsplit::resident(first + 1, page), 0);
    assert_eq!(memsplit::resident(usize::MAX, page), 0);
    assert_eq!(memsplit::resident(first, usize::MAX), 0);
    let n = memsplit::resident(first + 1, 511 * page - 1);
    assert_eq!(n % page, 0);
    assert!((page..=510 * page).contains(&n), "sampled {n} bytes");
    std::hint::black_box(bytes);
}
