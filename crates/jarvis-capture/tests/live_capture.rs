//! Live capture checks against the real desktop. Run by hand:
//! `cargo test -p jarvis-capture -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use jarvis_capture::{Capture, CaptureOptions, CaptureTarget};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow, WINDOW_EX_STYLE,
    WINDOW_STYLE, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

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

/// NFR-5: capture + downscale + JPEG encode of a >1280-wide screen in under 15 ms.
///
/// A small black popup is toggled on the primary monitor to make WGC deliver fresh
/// frames inside one long-lived session (the steady-state case the agent runs in);
/// the first frame and the first two toggles are warm-up and not counted.
#[test]
#[ignore = "needs a real desktop"]
fn full_frame_pipeline_meets_nfr5_on_a_wide_screen() {
    let capture = Capture::start(CaptureTarget::PrimaryMonitor, CaptureOptions::default())
        .expect("capture session should start");
    let first = capture
        .capture_next(Duration::from_secs(5))
        .expect("first frame should arrive");
    let source = (first.stats.source_width, first.stats.source_height);
    if source.0.max(source.1) <= 1280 {
        println!(
            "skipping the NFR-5 assertion: primary monitor is {}x{} (not wider than 1280)",
            source.0, source.1
        );
        return;
    }
    let mut latest = capture.latest();
    // SS_BLACKRECT (0x4) paints a solid black popup without a message pump.
    // SAFETY: plain Win32 window creation with null parent/instance and static strings.
    let probe = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!(""),
            WS_POPUP | WS_VISIBLE | WINDOW_STYLE(0x4),
            200,
            200,
            640,
            400,
            None,
            None,
            None,
            None,
        )
    }
    .expect("probe window should be created");
    // SAFETY: `probe` is a live window created above.
    unsafe {
        let _ = UpdateWindow(probe);
    }

    let mut totals = Vec::new();
    for toggle in 0..25 {
        // SAFETY: `probe` is a live window; ShowWindow/UpdateWindow only touch it.
        unsafe {
            let _ = ShowWindow(
                probe,
                if toggle % 2 == 0 {
                    SW_SHOWNOACTIVATE
                } else {
                    SW_HIDE
                },
            );
            let _ = UpdateWindow(probe);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut changed = false;
        while Instant::now() < deadline {
            if latest.has_changed().unwrap_or(false) {
                changed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !changed {
            println!("toggle {toggle} produced no captured frame; skipping");
            continue;
        }
        let _ = latest.borrow_and_update();
        let captured = capture
            .capture_next(Duration::from_secs(2))
            .expect("changed frame should be available");
        let stats = captured.stats;
        println!(
            "toggle {toggle}: {}x{} -> {}x{}: grab {:.2} ms, prepare {:.2} ms, encode {:.2} ms, total {:.2} ms",
            stats.source_width,
            stats.source_height,
            captured.frame.width,
            captured.frame.height,
            stats.grab_ms,
            stats.prepare_ms,
            stats.encode_ms,
            stats.total_ms
        );
        if toggle >= 2 {
            totals.push(stats.total_ms);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: `probe` is a live window owned by this test; destroy it before the session ends.
    unsafe {
        let _ = DestroyWindow(probe);
    }
    assert!(
        totals.len() >= 5,
        "expected at least 5 warm frame samples, got {}",
        totals.len()
    );
    totals.sort_by(f64::total_cmp);
    let median = totals[totals.len() / 2];
    assert!(
        median < 15.0,
        "NFR-5: median frame pipeline {median:.2} ms must be under 15 ms"
    );
}
