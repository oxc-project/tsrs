use std::time::{Duration, UNIX_EPOCH};

use tsrs_execute::tsc::format_local_time_03_04_05_pm;

fn timestamp(seconds: u64) -> String {
    format_local_time_03_04_05_pm(UNIX_EPOCH + Duration::from_secs(seconds))
}

#[test]
fn watch_clock_formats_midnight_and_noon() {
    if !crate::isolated::in_child_with_env(
        "watch_time::watch_clock_formats_midnight_and_noon",
        &[("TZ", "UTC")],
    ) {
        return;
    }
    assert_eq!(timestamp(1_735_689_845), "12:04:05 AM");
    assert_eq!(timestamp(1_735_733_045), "12:04:05 PM");
    assert_eq!(timestamp(1_735_772_645), "11:04:05 PM");
}

#[cfg(unix)]
#[test]
fn watch_clock_tracks_an_offset_change_without_restarting() {
    if !std::path::Path::new("/usr/share/zoneinfo/America/New_York").is_file()
        || !crate::isolated::in_child_with_env(
            "watch_time::watch_clock_tracks_an_offset_change_without_restarting",
            &[("TZ", "America/New_York")],
        )
    {
        return;
    }
    // New York advanced from 01:59:59 to 03:00:00 on March 9, 2025.
    assert_eq!(timestamp(1_741_503_599), "01:59:59 AM");
    assert_eq!(timestamp(1_741_503_600), "03:00:00 AM");
}
