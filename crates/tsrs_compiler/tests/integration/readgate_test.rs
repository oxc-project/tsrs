use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tsrs_compiler::readgate::{READERS, ReadGate};

// Every job is read and handled exactly once, by at most `READERS` workers at a time. The loader uses the gate only on
// macOS and for large programs, so this is what tests it elsewhere.
#[test]
fn every_job_is_read_once_by_a_limited_number_of_readers() {
    const WORKERS: usize = 8;
    const JOBS: usize = 200;

    let gate = ReadGate::default();
    let reading = AtomicUsize::new(0);
    let most_reading = AtomicUsize::new(0);
    let handed_off = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    let read = |&job: &usize| {
        most_reading.fetch_max(reading.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_micros(20));
        reading.fetch_sub(1, Ordering::SeqCst);
        job * 2
    };
    std::thread::scope(|scope| {
        for worker in 0..WORKERS {
            let (gate, done, handed_off, read) = (&gate, &done, &handed_off, &read);
            scope.spawn(move || {
                for i in 0..JOBS {
                    let last = gate.submit(worker * JOBS + i, read, |job, result| {
                        handed_off.fetch_add(1, Ordering::SeqCst);
                        done.lock().unwrap().push((job, result));
                    });
                    done.lock().unwrap().extend(last);
                }
            });
        }
    });

    let mut done = done.into_inner().unwrap();
    done.sort_unstable();
    assert_eq!(done, (0..WORKERS * JOBS).map(|job| (job, job * 2)).collect::<Vec<_>>());
    assert!(most_reading.into_inner() <= READERS);
    assert!(handed_off.into_inner() > 0, "no job was queued");
}
