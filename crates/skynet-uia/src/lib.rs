//! UI Automation client for Skynet.
//!
//! A dedicated COM MTA thread owns an `IUIAutomation` client and one cache request.
//! Callers send [`SnapshotTarget`]/[`SnapshotOptions`] requests over a bounded channel
//! and receive a [`UiTree`] (see `docs/05-WINDOWS-PLATFORM.md` §2 and
//! `docs/03-ACTION-IR.md` §5 for the password and pruning rules).
//!
//! ```no_run
//! use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};
//!
//! let uia = Uia::spawn()?;
//! let tree = uia.snapshot(SnapshotTarget::Foreground, &SnapshotOptions::default())?;
//! println!("{} nodes", tree.nodes.len());
//! # Ok::<(), skynet_uia::UiaError>(())
//! ```

mod action;
mod com;
mod control_type;
mod error;
mod events;
mod snapshot;
mod tree;
mod win;
mod windows_list;
mod worker;

pub use action::{ActOutcome, ElementAction, StaleReason, is_spreadsheet_cell};
pub use error::UiaError;

use skynet_core::ir::ElRef;
use skynet_core::obs::UiTree;
use skynet_core::traits::{LiveFocus, UiChange};
use tokio::sync::{broadcast, mpsc, oneshot};

/// Capacity of the UI change broadcast channel.
const CHANGE_CHANNEL_CAPACITY: usize = 256;

/// Which window a snapshot should capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotTarget {
    /// The current foreground window.
    Foreground,
    /// A specific window handle.
    Window(isize),
}

/// Limits applied while taking a snapshot (`docs/03-ACTION-IR.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotOptions {
    /// Maximum tree depth to descend (root window = 0). Clamped to 64 internally.
    pub max_depth: u16,
    /// Maximum number of nodes kept in the resulting [`UiTree`].
    pub max_nodes: usize,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            max_depth: 12,
            max_nodes: 400,
        }
    }
}

/// Handle to the dedicated UI Automation thread.
///
/// Clones share the same thread; the thread stops when the last handle is dropped.
#[derive(Debug, Clone)]
pub struct Uia {
    tx: mpsc::Sender<worker::Request>,
    changes: broadcast::Sender<UiChange>,
}

impl Uia {
    /// Starts the UIA thread and waits until COM and the cache request are ready.
    pub fn spawn() -> Result<Self, UiaError> {
        let (tx, rx) = mpsc::channel(16);
        let (changes, _) = broadcast::channel(CHANGE_CHANNEL_CAPACITY);
        let worker_changes = changes.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("skynet-uia".to_owned())
            .spawn(move || worker::run(rx, ready_tx, worker_changes))
            .map_err(|err| UiaError::ThreadSpawn(err.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { tx, changes }),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(UiaError::WorkerStopped),
        }
    }

    /// Blocking lookup of a public control's role, label and availability at a physical point.
    pub fn inspect(&self, x: i32, y: i32) -> Option<(&'static str, String, bool)> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .blocking_send(worker::Request::Inspect { x, y, reply })
            .ok()?;
        rx.blocking_recv().ok().flatten()
    }

    /// Takes a snapshot, blocking the calling thread until the UIA thread answers.
    ///
    /// Do not call this from an async runtime worker thread; use [`Uia::snapshot_async`]
    /// or `tokio::task::spawn_blocking` there.
    pub fn snapshot(
        &self,
        target: SnapshotTarget,
        opts: &SnapshotOptions,
    ) -> Result<UiTree, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .blocking_send(worker::Request::Snapshot {
                target,
                opts: *opts,
                reply: reply_tx,
            })
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx
            .blocking_recv()
            .map_err(|_| UiaError::WorkerStopped)?
    }

    /// Takes a snapshot without blocking an async runtime worker thread.
    pub async fn snapshot_async(
        &self,
        target: SnapshotTarget,
        opts: &SnapshotOptions,
    ) -> Result<UiTree, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(worker::Request::Snapshot {
                target,
                opts: *opts,
                reply: reply_tx,
            })
            .await
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx.await.map_err(|_| UiaError::WorkerStopped)?
    }

    /// Performs an element action on an element from the most recent snapshot, blocking
    /// the calling thread until the UIA thread answers.
    ///
    /// The element is re-validated right before acting (FR-23); [`ActOutcome::Stale`]
    /// means the caller must re-observe. Drive-mode fallbacks (click, type, wheel) are
    /// not performed here. Do not call this from an async runtime worker thread; use
    /// [`Uia::act_async`] or `spawn_blocking` there.
    ///
    /// # Errors
    /// Returns [`UiaError::UnknownElement`] when `el` is not part of the latest snapshot,
    /// [`UiaError::PasswordField`] for protected or unclassified fields, or
    /// [`UiaError::WorkerStopped`] when the UIA thread is gone.
    pub fn act(&self, el: ElRef, action: ElementAction) -> Result<ActOutcome, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .blocking_send(worker::Request::Act {
                scope: None,
                el,
                action,
                reply: reply_tx,
            })
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx
            .blocking_recv()
            .map_err(|_| UiaError::WorkerStopped)?
    }

    /// Performs an element action without blocking an async runtime worker thread.
    ///
    /// # Errors
    /// Same as [`Uia::act`].
    pub async fn act_async(
        &self,
        el: ElRef,
        action: ElementAction,
    ) -> Result<ActOutcome, UiaError> {
        self.act_scoped_async(el, action, None).await
    }

    /// When scoped, check the latest snapshot and live process on the UIA thread.
    /// The scope holds the observed HWND, allowed executable and foreground requirement.
    ///
    /// # Errors
    /// Same as [`Uia::act`]. A mismatched target is stale.
    pub async fn act_scoped_async(
        &self,
        el: ElRef,
        action: ElementAction,
        scope: Option<(isize, String, bool)>,
    ) -> Result<ActOutcome, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(worker::Request::Act {
                scope,
                el,
                action,
                reply: reply_tx,
            })
            .await
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx.await.map_err(|_| UiaError::WorkerStopped)?
    }

    /// The foreground window and the element that has the keyboard focus right now. Element
    /// references of the latest snapshot stay valid.
    ///
    /// # Errors
    /// Returns [`UiaError::WorkerStopped`] if the UIA thread has exited.
    pub async fn live_focus_async(&self) -> Result<LiveFocus, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(worker::Request::Focus { reply: reply_tx })
            .await
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx.await.map_err(|_| UiaError::WorkerStopped)
    }

    /// UI change events (focus, structure, watched properties, new windows) of the latest
    /// snapshot target, for the settle detector. Handlers are registered on each snapshot
    /// of a new window.
    #[must_use]
    pub fn subscribe_changes(&self) -> broadcast::Receiver<UiChange> {
        self.changes.subscribe()
    }

    /// The node `el` was captured as in the latest snapshot (bounds, name, patterns), used
    /// by Drive-mode fallbacks such as clicking the element's centre.
    ///
    /// # Errors
    /// Returns [`UiaError::WorkerStopped`] if the UIA thread has exited.
    pub async fn node_async(
        &self,
        el: ElRef,
    ) -> Result<Option<skynet_core::obs::UiNode>, UiaError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(worker::Request::Node {
                el,
                reply: reply_tx,
            })
            .await
            .map_err(|_| UiaError::WorkerStopped)?;
        reply_rx.await.map_err(|_| UiaError::WorkerStopped)
    }
}
pub use win::private_target;
pub use windows_list::{open_windows, pick_window};
