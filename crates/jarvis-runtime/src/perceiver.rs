//! The Windows [`Perceiver`]: a UI Automation snapshot plus an optional captured frame
//! (`docs/05-WINDOWS-PLATFORM.md` §1–§2).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use jarvis_capture::{CaptureOptions, CaptureTarget, capture_once, draw_marks};
use jarvis_core::CoreError;
use jarvis_core::config::{ImagePolicy, PerceptionConfig};
use jarvis_core::ir::ObsId;
use jarvis_core::mode::Mode;
use jarvis_core::obs::{Observation, RenderOptions, frame_marks};
use jarvis_core::traits::{ObserveRequest, Perceiver, UiChange};
use jarvis_uia::{SnapshotOptions, SnapshotTarget, Uia};
use tokio::sync::broadcast;

/// How long one frame may take before the observation goes without it.
const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Produces observations from the live desktop.
pub struct WindowsPerceiver {
    uia: Uia,
    mode: Mode,
    snapshot: SnapshotOptions,
    capture: CaptureOptions,
    max_elements: usize,
    max_depth: u16,
    image_policy: ImagePolicy,
    next_obs: AtomicU64,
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
            next_obs: AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl Perceiver for WindowsPerceiver {
    async fn observe(&self, req: ObserveRequest) -> Result<Observation, CoreError> {
        let target = req
            .hwnd
            .map_or(SnapshotTarget::Foreground, SnapshotTarget::Window);
        let tree = self
            .uia
            .snapshot_async(target, &self.snapshot)
            .await
            .map_err(|err| CoreError::Other(err.to_string()))?;
        let obs_id = ObsId(self.next_obs.fetch_add(1, Ordering::Relaxed));
        let mut observation = Observation::new(obs_id, self.mode, tree);
        if req.include_frame && self.image_policy != ImagePolicy::Never {
            let hwnd = (observation.tree.hwnd != 0)
                .then_some(observation.tree.hwnd)
                .or(req.hwnd);
            let target = hwnd.map_or(CaptureTarget::ForegroundWindow, CaptureTarget::Window);
            let options = self.capture.clone();
            let captured =
                tokio::task::spawn_blocking(move || capture_once(target, options, FRAME_TIMEOUT))
                    .await;
            match captured {
                Ok(Ok(captured)) => {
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
                Ok(Err(err)) => observation
                    .errors
                    .push(format!("frame capture failed: {err}")),
                Err(err) => observation
                    .errors
                    .push(format!("frame capture task failed: {err}")),
            }
        }
        Ok(observation)
    }

    fn subscribe_changes(&self) -> broadcast::Receiver<UiChange> {
        self.uia.subscribe_changes()
    }
}
