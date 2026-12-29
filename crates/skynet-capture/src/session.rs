//! Capture session driver: dedicated thread, `watch` publication and one-shot requests.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use skynet_core::obs::Frame;
use tokio::sync::{mpsc, oneshot, watch};

use crate::CaptureTarget;
use crate::error::CaptureError;
use crate::process::{self, CaptureOptions, ProcessedFrame, RawFrame};
use crate::thumbnail::ChangeTracker;
use crate::wgc::{Grab, PlatformCapture};

/// Frame-rate cap while acting (a frame was requested within [`ACTIVE_WINDOW`]):
/// 30 fps (`docs/05-WINDOWS-PLATFORM.md` §1).
const ACTIVE_FPS: u32 = 30;
/// Frame-rate cap while idle (no recent frame request): 2 fps.
const IDLE_FPS: u32 = 2;
/// How long a frame request marks the capture as acting.
const ACTIVE_WINDOW: Duration = Duration::from_secs(1);

/// Throttles change-driven WGC frames to at most 30 fps while acting and 2 fps while
/// idle. Requests bypass the cap and grab the newest frame straight from the pool.
#[derive(Debug, Default)]
pub(crate) struct RateGate {
    last_request: Option<Instant>,
    last_grab: Option<Instant>,
}

impl RateGate {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether a `FrameArrived` at `now` may grab and process a frame. While a caller is
    /// waiting the cap does not apply: a still window may never send another frame.
    pub(crate) fn allow_frame(&mut self, now: Instant, waiting: bool) -> bool {
        let interval = if self.is_active(now) {
            Duration::from_secs_f64(1.0 / f64::from(ACTIVE_FPS))
        } else {
            Duration::from_secs_f64(1.0 / f64::from(IDLE_FPS))
        };
        match self.last_grab {
            Some(last) if !waiting && now.saturating_duration_since(last) < interval => false,
            _ => {
                self.last_grab = Some(now);
                true
            }
        }
    }

    /// A caller asked for a frame at `now`: acting starts and the request bypasses the cap.
    pub(crate) fn on_request(&mut self, now: Instant) {
        self.last_request = Some(now);
        self.last_grab = Some(now);
    }

    fn is_active(&self, now: Instant) -> bool {
        self.last_request
            .is_some_and(|at| now.saturating_duration_since(at) < ACTIVE_WINDOW)
    }
}

/// Events delivered to the capture thread.
pub(crate) enum DriverEvent {
    /// A new WGC frame is available.
    FrameArrived,
    /// Caller wants the next frame by the given timeout (answered on the oneshot).
    CaptureNext(oneshot::Sender<Result<CapturedFrame, CaptureError>>),
    /// Stop the capture thread.
    Stop,
}

/// Timing breakdown of one captured frame, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    /// Width of the raw captured texture in pixels.
    pub source_width: u32,
    /// Height of the raw captured texture in pixels.
    pub source_height: u32,
    /// Time from fetching the frame through the GPU downscale (when used) to finishing
    /// the CPU copy.
    pub grab_ms: f64,
    /// Masking, thumbnail and CPU downscale fallback time.
    pub prepare_ms: f64,
    /// JPEG encoding time.
    pub encode_ms: f64,
    /// Whole frame pipeline time (`grab_ms + prepare_ms + encode_ms`).
    pub total_ms: f64,
}

/// A captured [`Frame`] together with its timing breakdown.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    /// The frame that can be attached to an observation.
    pub frame: Frame,
    /// Per-frame timings.
    pub stats: FrameStats,
}

/// A running screen capture session.
///
/// Frames are published on a `watch` channel (see [`Capture::latest`]); each new frame
/// replaces the previous one. Frames that did not change are skipped unless requested.
pub struct Capture {
    events_tx: mpsc::Sender<DriverEvent>,
    frames: watch::Receiver<Option<Frame>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Capture {
    /// Starts capturing `target` on a dedicated thread.
    ///
    /// # Errors
    /// Returns an error when WinRT/Direct3D could not be initialized, the target window is
    /// gone, or the capture thread could not start.
    pub fn start(target: CaptureTarget, options: CaptureOptions) -> Result<Self, CaptureError> {
        let (events_tx, events_rx) = mpsc::channel(64);
        let (frame_tx, frame_rx) = watch::channel(None);
        let (ready_tx, ready_rx) = oneshot::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_events = events_tx.clone();
        let thread_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name("skynet-capture".to_owned())
            .spawn(move || {
                capture_thread(
                    target,
                    options,
                    thread_events,
                    events_rx,
                    frame_tx,
                    ready_tx,
                    thread_stop,
                );
            })
            .map_err(|err| {
                CaptureError::Platform(format!("could not spawn capture thread: {err}"))
            })?;
        match ready_rx.blocking_recv() {
            Ok(Ok(())) => Ok(Self {
                events_tx,
                frames: frame_rx,
                stop,
                join: Some(join),
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(CaptureError::WorkerStopped)
            }
        }
    }

    /// A receiver for the latest published frame (`None` before the first frame).
    #[must_use]
    pub fn latest(&self) -> watch::Receiver<Option<Frame>> {
        self.frames.clone()
    }

    /// Returns the current screen content without blocking an async runtime worker thread.
    ///
    /// Answers at once with the newest frame (encoding it first if change detection skipped
    /// it); only before the first frame does it wait for one. WGC sends frames on change only,
    /// so waiting for a *new* frame on a still screen could never finish.
    ///
    /// # Errors
    /// Returns [`CaptureError::Timeout`] when no frame arrives within `timeout`, or
    /// [`CaptureError::WorkerStopped`] when the capture thread is gone.
    pub async fn capture_next_async(
        &self,
        timeout: Duration,
    ) -> Result<CapturedFrame, CaptureError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.events_tx
            .send(DriverEvent::CaptureNext(reply_tx))
            .await
            .map_err(|_| CaptureError::WorkerStopped)?;
        match tokio::time::timeout(timeout, reply_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CaptureError::WorkerStopped),
            Err(_) => Err(CaptureError::Timeout {
                ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            }),
        }
    }

    /// Blocking version of [`Capture::capture_next_async`] for synchronous callers.
    ///
    /// # Errors
    /// Same as [`Capture::capture_next_async`].
    pub fn capture_next(&self, timeout: Duration) -> Result<CapturedFrame, CaptureError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|err| {
                CaptureError::Platform(format!("could not start timer runtime: {err}"))
            })?;
        runtime.block_on(self.capture_next_async(timeout))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // The flag guarantees exit even if the events channel is full and `Stop` cannot be
        // queued; `try_send` wakes the thread when there is room.
        self.stop.store(true, Ordering::Release);
        let _ = self.events_tx.try_send(DriverEvent::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Starts a capture session, grabs one frame and stops the session again.
///
/// # Errors
/// Same as [`Capture::start`] and [`Capture::capture_next`].
pub fn capture_once(
    target: CaptureTarget,
    options: CaptureOptions,
    timeout: Duration,
) -> Result<CapturedFrame, CaptureError> {
    let capture = Capture::start(target, options)?;
    capture.capture_next(timeout)
}

#[allow(clippy::too_many_arguments)]
fn capture_thread(
    target: CaptureTarget,
    options: CaptureOptions,
    events_tx: mpsc::Sender<DriverEvent>,
    mut events_rx: mpsc::Receiver<DriverEvent>,
    frame_tx: watch::Sender<Option<Frame>>,
    ready_tx: oneshot::Sender<Result<(), CaptureError>>,
    stop: Arc<AtomicBool>,
) {
    let mut platform = match PlatformCapture::new(target, events_tx, options.max_edge) {
        Ok(platform) => {
            let _ = ready_tx.send(Ok(()));
            platform
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };
    let mut next_id: u64 = 0;
    let mut tracker = ChangeTracker::new(options.change_threshold);
    // One entry per waiting caller: a few observations can share a session.
    let mut pending: VecDeque<oneshot::Sender<Result<CapturedFrame, CaptureError>>> =
        VecDeque::new();
    let mut gate = RateGate::new();
    // What the screen currently looks like: an encoded frame, or the newest raw frame that
    // change detection skipped (encoded on demand). WGC delivers frames on change only, so a
    // request on a still screen must be answered from here instead of waiting for a new one.
    let mut current = Current::Nothing;

    loop {
        let Some(event) = events_rx.blocking_recv() else {
            break;
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        match event {
            DriverEvent::Stop => break,
            DriverEvent::CaptureNext(reply) => {
                gate.on_request(Instant::now());
                // Pick up a frame the rate cap left in the pool (or one that arrived since
                // the last grab) so an observation sees the newest screen content.
                let fresh = match platform.grab() {
                    Ok(Grab::Ready { raw, grab_ms }) => {
                        match process::process_frame(&raw, &options, &mut tracker, true) {
                            Ok(processed) => Ok(processed.map(|processed| {
                                next_id = next_id.wrapping_add(1);
                                build_captured(next_id, processed, grab_ms, &raw)
                            })),
                            Err(err) => Err(err),
                        }
                    }
                    Ok(Grab::NotReady) => Ok(None),
                    Err(err) => Err(err),
                };
                let reply = match fresh {
                    Err(err) => {
                        let _ = reply.send(Err(err));
                        continue;
                    }
                    Ok(Some(captured)) => {
                        frame_tx.send_replace(Some(captured.frame.clone()));
                        let _ = reply.send(Ok(captured.clone()));
                        answer_pending(&mut pending, &captured);
                        current = Current::Encoded(captured);
                        continue;
                    }
                    Ok(None) => reply,
                };
                match std::mem::take(&mut current) {
                    Current::Nothing => pending.push_back(reply),
                    Current::Encoded(captured) => {
                        let _ = reply.send(Ok(captured.clone()));
                        current = Current::Encoded(captured);
                    }
                    Current::Raw { raw, grab_ms } => {
                        match process::process_frame(&raw, &options, &mut tracker, true) {
                            Ok(Some(processed)) => {
                                next_id = next_id.wrapping_add(1);
                                let captured = build_captured(next_id, processed, grab_ms, &raw);
                                frame_tx.send_replace(Some(captured.frame.clone()));
                                let _ = reply.send(Ok(captured.clone()));
                                answer_pending(&mut pending, &captured);
                                current = Current::Encoded(captured);
                            }
                            Ok(None) => {
                                current = Current::Raw { raw, grab_ms };
                                pending.push_back(reply);
                            }
                            Err(err) => {
                                let _ = reply.send(Err(err));
                            }
                        }
                    }
                }
            }
            DriverEvent::FrameArrived => {
                if !gate.allow_frame(Instant::now(), !pending.is_empty()) {
                    // Rate cap: the newest frame stays in the WGC pool for the next allowed
                    // frame or request.
                    continue;
                }
                // One grab per wake-up: `grab` copies only the newest ready frame, so a
                // constantly changing screen cannot starve requests queued behind this event.
                match platform.grab() {
                    Ok(Grab::NotReady) => {}
                    Ok(Grab::Ready { raw, grab_ms }) => {
                        let force = !pending.is_empty();
                        match process::process_frame(&raw, &options, &mut tracker, force) {
                            Ok(Some(processed)) => {
                                next_id = next_id.wrapping_add(1);
                                let captured = build_captured(next_id, processed, grab_ms, &raw);
                                frame_tx.send_replace(Some(captured.frame.clone()));
                                answer_pending(&mut pending, &captured);
                                current = Current::Encoded(captured);
                            }
                            Ok(None) => {
                                current = Current::Raw { raw, grab_ms };
                            }
                            Err(err) => {
                                tracing::debug!(error = %err, "captured frame could not be processed");
                                fail_pending(&mut pending, &err);
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "captured frame could not be grabbed");
                        fail_pending(&mut pending, &err);
                    }
                }
            }
        }
    }
    while let Some(reply) = pending.pop_front() {
        let _ = reply.send(Err(CaptureError::WorkerStopped));
    }
}

type FrameReply = oneshot::Sender<Result<CapturedFrame, CaptureError>>;

fn answer_pending(pending: &mut VecDeque<FrameReply>, captured: &CapturedFrame) {
    while let Some(reply) = pending.pop_front() {
        let _ = reply.send(Ok(captured.clone()));
    }
}

fn fail_pending(pending: &mut VecDeque<FrameReply>, err: &CaptureError) {
    while let Some(reply) = pending.pop_front() {
        let _ = reply.send(Err(err.clone()));
    }
}

/// The newest known screen content on the capture thread.
#[derive(Default)]
enum Current {
    /// No frame has arrived yet.
    #[default]
    Nothing,
    /// The newest frame, already encoded.
    Encoded(CapturedFrame),
    /// The newest frame was unchanged and not encoded; it is encoded when requested.
    Raw { raw: RawFrame, grab_ms: f64 },
}

fn build_captured(
    id: u64,
    processed: ProcessedFrame,
    grab_ms: f64,
    raw: &RawFrame,
) -> CapturedFrame {
    let frame = Frame {
        id,
        captured_at: Instant::now(),
        width: processed.width,
        height: processed.height,
        scale_x: processed.scale_x,
        scale_y: processed.scale_y,
        origin_x: raw.origin_x,
        origin_y: raw.origin_y,
        jpeg: processed.jpeg,
        dirty: processed.dirty,
    };
    let stats = FrameStats {
        source_width: raw.source_width,
        source_height: raw.source_height,
        grab_ms,
        prepare_ms: processed.prepare_ms,
        encode_ms: processed.encode_ms,
        total_ms: grab_ms + processed.total_ms,
    };
    CapturedFrame { frame, stats }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_frames_are_capped_at_two_fps() {
        let base = Instant::now();
        let mut gate = RateGate::new();
        assert!(gate.allow_frame(base, false));
        assert!(!gate.allow_frame(base + Duration::from_millis(100), false));
        assert!(!gate.allow_frame(base + Duration::from_millis(499), false));
        assert!(gate.allow_frame(base + Duration::from_millis(500), false));
        assert!(!gate.allow_frame(base + Duration::from_millis(700), false));
        assert!(gate.allow_frame(base + Duration::from_millis(1000), false));
    }

    #[test]
    fn a_waiting_caller_bypasses_the_cap() {
        // A maximized window first sends a frame of another size. The pool is recreated and
        // the right frame follows within the cap. It must not be left in the pool.
        let base = Instant::now();
        let mut gate = RateGate::new();
        gate.on_request(base);
        assert!(gate.allow_frame(base + Duration::from_millis(1), true));
        assert!(gate.allow_frame(base + Duration::from_millis(3), true));
        assert!(!gate.allow_frame(base + Duration::from_millis(5), false));
    }

    #[test]
    fn a_recent_request_raises_the_cap_to_thirty_fps() {
        let base = Instant::now();
        let mut gate = RateGate::new();
        assert!(gate.allow_frame(base, false));
        gate.on_request(base + Duration::from_millis(10));
        // 30 fps: at least 33.3 ms between frames while acting.
        assert!(!gate.allow_frame(base + Duration::from_millis(30), false));
        assert!(gate.allow_frame(base + Duration::from_millis(44), false));
        assert!(!gate.allow_frame(base + Duration::from_millis(60), false));
        assert!(gate.allow_frame(base + Duration::from_millis(78), false));
        // One second after the last request the capture is idle again (2 fps).
        assert!(gate.allow_frame(base + Duration::from_millis(1100), false));
        assert!(!gate.allow_frame(base + Duration::from_millis(1150), false));
        assert!(!gate.allow_frame(base + Duration::from_millis(1599), false));
        assert!(gate.allow_frame(base + Duration::from_millis(1600), false));
    }
}
