//! Live capture checks against the real desktop. Run by hand:
//! `cargo test -p jarvis-capture -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use jarvis_capture::{Capture, CaptureOptions, CaptureTarget};

#[test]
#[ignore = "needs a real desktop"]
fn repeated_requests_return_the_current_frame_without_waiting_for_a_change() {
    let capture = Capture::start(CaptureTarget::PrimaryMonitor, CaptureOptions::default())
        .expect("capture session should start");
    let first = capture
        .capture_next(Duration::from_secs(5))
        .expect("first frame should arrive");
    assert!(!first.frame.jpeg.is_empty());
    for _ in 0..3 {
        let started = Instant::now();
        let frame = capture
            .capture_next(Duration::from_secs(5))
            .expect("current frame should be returned");
        let elapsed = started.elapsed();
        println!(
            "frame {} in {:.1} ms",
            frame.frame.id,
            elapsed.as_secs_f64() * 1000.0
        );
        assert!(
            elapsed < Duration::from_millis(150),
            "a still screen must not block until the next change ({elapsed:?})"
        );
    }
}
