//! Live desktop test for the UIA snapshot.
//!
//! Manual setup: open Notepad (or any normal window) with a visible edit control,
//! leave it in the foreground, and run
//! `cargo test -p skynet-uia -- --ignored --nocapture`.

use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};

#[test]
#[ignore = "requires a live foreground window on an interactive desktop"]
fn snapshots_the_foreground_window() {
    let uia = Uia::spawn().expect("UIA thread should start");
    let tree = uia
        .snapshot(SnapshotTarget::Foreground, &SnapshotOptions::default())
        .expect("foreground snapshot should succeed");
    eprintln!(
        "snapshot: {} nodes, window={:?}, process={:?}",
        tree.nodes.len(),
        tree.window_title,
        tree.process_name
    );
    assert!(
        !tree.nodes.is_empty(),
        "snapshot should contain at least the window"
    );
    assert_eq!(
        tree.nodes[0].depth, 0,
        "root window should be first at depth 0"
    );
}
