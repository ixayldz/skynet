//! The Windows [`Perceiver`]: a UI Automation snapshot plus an optional captured frame
//! (`docs/05-WINDOWS-PLATFORM.md` §1–§2).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use skynet_capture::{
    Capture, CaptureOptions, CaptureTarget, CapturedFrame, capture_once, draw_marks,
};
use skynet_core::CoreError;
use skynet_core::config::{ImagePolicy, PerceptionConfig};
use skynet_core::ir::ObsId;
use skynet_core::mode::Mode;
use skynet_core::obs::{Frame, Observation, RenderOptions, UiTree, frame_marks};
use skynet_core::traits::{LiveFocus, ObserveRequest, Perceiver, UiChange};
use skynet_uia::{SnapshotOptions, SnapshotTarget, Uia};
use tokio::sync::{broadcast, watch};

/// How long one frame may take before the observation goes without it.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an unused capture session is kept. Reusing it across the observations of a
/// task avoids the ~390 ms WGC session startup per frame; an idle session is closed after
/// this time (0 fps, no capture indicator between tasks).
const SESSION_IDLE_TTL: Duration = Duration::from_secs(5);

/// A capture session cached for one target window.
struct CachedSession {
    target: CaptureTarget,
    capture: Arc<Capture>,
    last_used: Instant,
    relay: tokio::task::JoinHandle<()>,
}

impl Drop for CachedSession {
    fn drop(&mut self) {
        self.relay.abort();
    }
}

// Settle observes watch versions only. Never retain or forward image bytes here.
async fn relay_changes(
    mut source: watch::Receiver<Option<Frame>>,
    changes: watch::Sender<Option<Frame>>,
) {
    while source.changed().await.is_ok() {
        if source
            .borrow_and_update()
            .as_ref()
            .is_some_and(|frame| frame.dirty)
        {
            changes.send_replace(None);
        }
    }
}

/// Produces observations from the live desktop.
pub struct WindowsPerceiver {
    uia: Uia,
    mode: Mode,
    snapshot: SnapshotOptions,
    capture: CaptureOptions,
    max_elements: usize,
    max_depth: u16,
    image_policy: ImagePolicy,
    /// Private mode (FR-13): only this process is read and captured.
    private_app: Option<String>,
    /// The live capture session of the current target, reused across observations.
    sessions: Arc<Mutex<Option<CachedSession>>>,
    frame_changes: watch::Sender<Option<Frame>>,
    next_obs: AtomicU64,
}

/// Private mode (FR-13): a window of another app is replaced by an empty tree that names
/// nothing (no title, no elements), so it never reaches a model; the note says why.
#[must_use]
pub fn private_filter(tree: UiTree, private_app: Option<&str>) -> (UiTree, Option<String>) {
    let Some(app) = private_app else {
        return (tree, None);
    };
    let app = app.trim();
    if !app.is_empty() && tree.process_name.eq_ignore_ascii_case(app) {
        return (tree, None);
    }
    hidden_window(app)
}

fn hidden_window(app: &str) -> (UiTree, Option<String>) {
    let hidden = UiTree {
        nodes: Vec::new(),
        focus: None,
        window_title: String::new(),
        process_name: String::new(),
        pid: 0,
        hwnd: 0,
    };
    let note = if app.is_empty() {
        "private mode is on but no app is chosen ([perception] private_app); nothing is read"
            .to_owned()
    } else {
        format!(
            "private mode: only {app} is read; this window is hidden. Ask the user to switch to {app}"
        )
    };
    (hidden, Some(note))
}

impl WindowsPerceiver {
    /// A perceiver for `uia` using the `[perception]` limits.
    #[must_use]
    pub fn new(uia: Uia, mode: Mode, perception: &PerceptionConfig) -> Self {
        let max_depth = u16::try_from(perception.max_depth).unwrap_or(u16::MAX);
        let max_nodes = usize::try_from(perception.max_elements).unwrap_or(usize::MAX);
        Self {
            uia,
            mode,
            snapshot: SnapshotOptions {
                max_depth,
                max_nodes,
            },
            capture: CaptureOptions {
                max_edge: perception.image_max_edge,
                jpeg_quality: perception.jpeg_quality,
                ..CaptureOptions::default()
            },
            max_elements: max_nodes,
            max_depth,
            image_policy: perception.image_policy,
            private_app: perception
                .private_mode
                .then(|| perception.private_app.clone()),
            sessions: Arc::new(Mutex::new(None)),
            frame_changes: watch::channel(None).0,
            next_obs: AtomicU64::new(1),
        }
    }

    /// Settle notifications across capture sessions. Only the watch version changes.
    #[must_use]
    pub fn subscribe_frames(&self) -> watch::Receiver<Option<Frame>> {
        self.frame_changes.subscribe()
    }

    /// Returns the live capture session for `target`, reusing the cached one when it is
    /// for the same target and fresh; starts one on the blocking pool otherwise.
    async fn capture_session(&self, target: CaptureTarget) -> Result<Arc<Capture>, String> {
        let sessions = Arc::clone(&self.sessions);
        let options = self.capture.clone();
        let changes = self.frame_changes.clone();
        let (capture, fresh) =
            tokio::task::spawn_blocking(move || -> Result<(Arc<Capture>, bool), String> {
                let mut guard = sessions.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(cached) = guard.as_ref() {
                    if cached.target == target && cached.last_used.elapsed() < SESSION_IDLE_TTL {
                        return Ok((Arc::clone(&cached.capture), false));
                    }
                }
                // Drop any stale session on this blocking thread; `Capture::drop` joins its thread.
                *guard = None;
                let capture =
                    Arc::new(Capture::start(target, options).map_err(|err| err.to_string())?);
                *guard = Some(CachedSession {
                    target,
                    capture: Arc::clone(&capture),
                    last_used: Instant::now(),
                    relay: tokio::spawn(relay_changes(capture.latest(), changes)),
                });
                Ok((capture, true))
            })
            .await
            .map_err(|err| format!("frame capture task failed: {err}"))??;
        if fresh {
            self.spawn_reaper(target, &capture);
        }
        Ok(capture)
    }

    /// Closes the cached session when no frame is requested for [`SESSION_IDLE_TTL`], so
    /// an idle Skynet holds no capture session (0 fps, no capture indicator).
    fn spawn_reaper(&self, target: CaptureTarget, capture: &Arc<Capture>) {
        let sessions = Arc::downgrade(&self.sessions);
        let watched = Arc::downgrade(capture);
        tokio::spawn(async move {
            let mut wait = SESSION_IDLE_TTL;
            loop {
                tokio::time::sleep(wait).await;
                let Some(sessions) = sessions.upgrade() else {
                    break;
                };
                let Some(watched) = watched.upgrade() else {
                    break;
                };
                let checked = tokio::task::spawn_blocking(move || {
                    let mut guard = sessions.lock().unwrap_or_else(PoisonError::into_inner);
                    let idle = guard.as_ref().and_then(|cached| {
                        (cached.target == target && Arc::ptr_eq(&cached.capture, &watched))
                            .then(|| cached.last_used.elapsed())
                    })?;
                    if idle >= SESSION_IDLE_TTL {
                        guard.take();
                        None
                    } else {
                        Some(SESSION_IDLE_TTL.saturating_sub(idle))
                    }
                })
                .await;
                match checked {
                    Ok(Some(remaining)) => wait = remaining.max(Duration::from_millis(1)),
                    _ => break,
                }
            }
        });
    }

    /// Captures one frame for `target`, reusing its session and retrying once with a
    /// fresh session when the cached one fails.
    async fn capture_frame(&self, target: CaptureTarget) -> Result<CapturedFrame, String> {
        if target == CaptureTarget::ForegroundWindow {
            // The foreground window is resolved when a session starts, so never cache it.
            let options = self.capture.clone();
            return tokio::task::spawn_blocking(move || {
                capture_once(target, options, FRAME_TIMEOUT)
            })
            .await
            .map_err(|err| format!("frame capture task failed: {err}"))?
            .map_err(|err| err.to_string());
        }
        let mut last_error = None;
        for attempt in 0..2 {
            let capture = self.capture_session(target).await?;
            match capture.capture_next_async(FRAME_TIMEOUT).await {
                Ok(captured) => {
                    self.mark_used(target, &capture);
                    return Ok(captured);
                }
                Err(err) => {
                    self.discard_session(target, &capture).await;
                    tracing::debug!(
                        error = %err,
                        attempt,
                        "capture session failed; a fresh session is started"
                    );
                    last_error = Some(err.to_string());
                }
            }
        }
        Err(last_error.unwrap_or_else(|| "frame capture failed".to_owned()))
    }

    fn mark_used(&self, target: CaptureTarget, capture: &Arc<Capture>) {
        let mut guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = guard.as_mut() {
            if cached.target == target && Arc::ptr_eq(&cached.capture, capture) {
                cached.last_used = Instant::now();
            }
        }
    }

    async fn discard_session(&self, target: CaptureTarget, capture: &Arc<Capture>) {
        let sessions = Arc::clone(&self.sessions);
        let failed = Arc::clone(capture);
        let _ = tokio::task::spawn_blocking(move || {
            let stale = {
                let mut guard = sessions.lock().unwrap_or_else(PoisonError::into_inner);
                let matches = guard.as_ref().is_some_and(|cached| {
                    cached.target == target && Arc::ptr_eq(&cached.capture, &failed)
                });
                if matches { guard.take() } else { None }
            };
            drop(stale);
        })
        .await;
    }
}

#[async_trait]
impl Perceiver for WindowsPerceiver {
    async fn observe(&self, req: ObserveRequest) -> Result<Observation, CoreError> {
        let target = req
            .hwnd
            .map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
        let app = self.private_app.as_deref();
        let (tree, hidden) = if let Some(target) = skynet_uia::private_target(target, app) {
            let tree = self
                .uia
                .snapshot_async(target, &self.snapshot)
                .await
                .map_err(|err| CoreError::Other(err.to_string()))?;
            private_filter(tree, app)
        } else {
            hidden_window(app.unwrap_or_default().trim())
        };
        let obs_id = ObsId(self.next_obs.fetch_add(1, Ordering::Relaxed));
        let mut observation = Observation::new(obs_id, self.mode, tree);
        if let Some(note) = hidden {
            observation.errors.push(note);
            return Ok(observation);
        }
        if req.include_frame && self.image_policy != ImagePolicy::Never {
            let hwnd = (observation.tree.hwnd != 0)
                .then_some(observation.tree.hwnd)
                .or(req.hwnd);
            let target = hwnd.map_or(CaptureTarget::ForegroundWindow, CaptureTarget::Window);
            match self.capture_frame(target).await {
                Ok(captured) => {
                    let frame = captured.frame;
                    let options = RenderOptions {
                        obs_id,
                        mode: self.mode,
                        frame: Some(frame.geometry()),
                        max_elements: self.max_elements,
                        max_depth: self.max_depth,
                        ..RenderOptions::default()
                    };
                    let marks = frame_marks(&observation.tree, &options);
                    let quality = self.capture.jpeg_quality;
                    let fallback = frame.clone();
                    let marked =
                        tokio::task::spawn_blocking(move || draw_marks(&frame, &marks, quality))
                            .await;
                    match marked {
                        Ok(Ok(frame)) => observation.frame = Some(frame),
                        Ok(Err(err)) => {
                            observation
                                .errors
                                .push(format!("Set-of-Marks drawing failed: {err}"));
                            observation.frame = Some(fallback);
                        }
                        Err(err) => {
                            observation
                                .errors
                                .push(format!("Set-of-Marks task failed: {err}"));
                            observation.frame = Some(fallback);
                        }
                    }
                }
                Err(err) => observation
                    .errors
                    .push(format!("frame capture failed: {err}")),
            }
        }
        Ok(observation)
    }

    fn subscribe_changes(&self) -> broadcast::Receiver<UiChange> {
        self.uia.subscribe_changes()
    }

    async fn find_window(&self, name: &str) -> Result<(LiveFocus, usize), String> {
        if self.private_app.is_some() {
            return Err("private mode stays in the chosen app".to_owned());
        }
        let windows = tokio::task::spawn_blocking(skynet_uia::open_windows)
            .await
            .map_err(|err| format!("the open windows could not be listed: {err}"))?;
        skynet_uia::pick_window(name, windows).ok_or_else(|| {
            "no open window has that name; ask the user, or use open to start the app".to_owned()
        })
    }

    async fn live_focus(&self) -> Option<LiveFocus> {
        // Private mode reads nothing outside the chosen app, and refuses raw key input anyway.
        if self.private_app.is_some() {
            return None;
        }
        Some(self.uia.live_focus_async().await.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::ElRef;
    use skynet_core::obs::UiNode;

    #[tokio::test]
    async fn settle_relay_ignores_clean_frames_and_survives_session_changes() {
        let (changes, mut receiver) = watch::channel(None);
        for dirty in [false, true, false, true] {
            let (tx, source) = watch::channel(None);
            tx.send_replace(Some(Frame {
                id: 1,
                captured_at: Instant::now(),
                width: 1,
                height: 1,
                scale_x: 1.0,
                scale_y: 1.0,
                origin_x: 0,
                origin_y: 0,
                jpeg: Vec::new().into(),
                dirty,
            }));
            drop(tx);
            relay_changes(source, changes.clone()).await;
            assert_eq!(receiver.has_changed().expect("open"), dirty);
            assert!(receiver.borrow_and_update().is_none());
        }
    }

    fn tree(process: &str) -> UiTree {
        UiTree {
            nodes: vec![UiNode::new(
                ElRef::new(1).expect("el"),
                "window",
                "Inbox - secret",
            )],
            focus: Some(0),
            window_title: "Inbox - secret".to_owned(),
            process_name: process.to_owned(),
            pid: 7,
            hwnd: 9,
        }
    }

    #[test]
    fn private_mode_reads_only_the_chosen_app() {
        assert!(
            private_filter(tree("notepad.exe"), None).1.is_none(),
            "off: everything"
        );
        let (kept, note) = private_filter(tree("OUTLOOK.EXE"), Some("outlook.exe"));
        assert_eq!((kept.nodes.len(), note), (1, None));
        let (hidden, note) = private_filter(tree("chrome.exe"), Some("OUTLOOK.EXE"));
        let note = note.expect("another app must be hidden");
        assert!(hidden.nodes.is_empty() && hidden.window_title.is_empty() && hidden.hwnd == 0);
        assert!(note.contains("OUTLOOK.EXE") && !note.contains("secret"));
        assert!(
            private_filter(tree("notepad.exe"), Some("  ")).1.is_some(),
            "no app chosen"
        );
    }
}
