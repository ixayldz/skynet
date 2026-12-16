//! Capture session driver: dedicated thread, `watch` publication and one-shot requests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use jarvis_core::obs::Frame;
use tokio::sync::{mpsc, oneshot, watch};

use crate::CaptureTarget;
use crate::error::CaptureError;
use crate::process::{self, CaptureOptions, ProcessedFrame, RawFrame};
use crate::thumbnail::ChangeTracker;
use crate::wgc::{Grab, PlatformCapture};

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
            .name("jarvis-capture".to_owned())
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
    let mut pending: Option<oneshot::Sender<Result<CapturedFrame, CaptureError>>> = None;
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
            DriverEvent::CaptureNext(reply) => match std::mem::take(&mut current) {
                Current::Nothing => pending = Some(reply),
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
                            current = Current::Encoded(captured);
                        }
                        Ok(None) => {
                            // Not produced with force = true; wait for the next frame instead.
                            pending = Some(reply);
                        }
                        Err(err) => {
                            let _ = reply.send(Err(err));
                        }
                    }
                }
            },
            DriverEvent::FrameArrived => {
                // One grab per wake-up: `grab` copies only the newest ready frame, so a
                // constantly changing screen cannot starve requests queued behind this event.
                {
                    match platform.grab() {
                        Ok(Grab::NotReady) => {}
                        Ok(Grab::Ready { raw, grab_ms }) => {
                            let force = pending.is_some();
                            match process::process_frame(&raw, &options, &mut tracker, force) {
                                Ok(Some(processed)) => {
                                    next_id = next_id.wrapping_add(1);
                                    let captured =
                                        build_captured(next_id, processed, grab_ms, &raw);
                                    frame_tx.send_replace(Some(captured.frame.clone()));
                                    if let Some(reply) = pending.take() {
                                        let _ = reply.send(Ok(captured.clone()));
                                    }
                                    current = Current::Encoded(captured);
                                }
                                Ok(None) => {
                                    current = Current::Raw { raw, grab_ms };
                                }
                                Err(err) => {
                                    tracing::debug!(error = %err, "captured frame could not be processed");
                                    if let Some(reply) = pending.take() {
                                        let _ = reply.send(Err(err));
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            tracing::debug!(error = %err, "captured frame could not be grabbed");
                            if let Some(reply) = pending.take() {
                                let _ = reply.send(Err(err));
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(reply) = pending.take() {
        let _ = reply.send(Err(CaptureError::WorkerStopped));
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
