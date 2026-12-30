//! Speculative start (`docs/07-BRAIN.md` §8): when push-to-talk goes down, observe the
//! target window and warm the model connection while the user is still speaking, so the
//! first planner turn can start as soon as the transcript arrives.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use skynet_core::model::ModelAdapter;
use skynet_core::obs::Observation;
use skynet_core::traits::{ObserveRequest, Perceiver};

use crate::run_cmd::VoiceStart;
use crate::runs::{VoiceClocks, now_ms};

mod speculative;
pub(crate) use speculative::Partials;

#[derive(Default)]
struct Slot {
    /// Increases with every key-down; late results of an older hold are dropped.
    generation: u64,
    observation: Option<(Observation, u64)>,
}

/// Prefetches an observation and warms the model on push-to-talk key-down.
pub(crate) struct Prefetcher {
    perceiver: Arc<dyn Perceiver>,
    adapter: Arc<dyn ModelAdapter>,
    request: ObserveRequest,
    runtime: tokio::runtime::Handle,
    slot: Arc<Mutex<Slot>>,
    speech_end_at: AtomicU64,
    pointer: Mutex<Option<skynet_core::ir::Point>>,
}

impl Prefetcher {
    pub(crate) fn new(
        perceiver: Arc<dyn Perceiver>,
        adapter: Arc<dyn ModelAdapter>,
        request: ObserveRequest,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            perceiver,
            adapter,
            request,
            runtime,
            slot: Arc::new(Mutex::new(Slot::default())),
            speech_end_at: AtomicU64::new(0),
            pointer: Mutex::new(None),
        }
    }

    /// Key down: start observing and warming in the background.
    pub(crate) fn key_down(&self) {
        let generation = self.warm();
        let perceiver = Arc::clone(&self.perceiver);
        let request = self.request.clone();
        let slot = Arc::clone(&self.slot);
        self.runtime.spawn(async move {
            match perceiver.observe(request).await {
                Ok(observation) => {
                    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
                    if slot.generation == generation {
                        slot.observation = Some((observation, now_ms()));
                    }
                }
                Err(err) => tracing::debug!(%err, "speculative observation failed"),
            }
        });
    }

    /// Somebody speaks, perhaps not to Skynet: only the connection is opened, the screen is
    /// not read, and what was read for an earlier sentence is dropped.
    pub(crate) fn warm(&self) -> u64 {
        let generation = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            slot.generation += 1;
            slot.observation = None;
            slot.generation
        };
        self.speech_end_at.store(0, Ordering::Relaxed);
        let adapter = Arc::clone(&self.adapter);
        self.runtime.spawn(async move {
            if let Err(err) = adapter.warm().await {
                tracing::debug!(%err, "model warm-up failed");
            }
        });
        generation
    }

    /// Key up: the user stopped speaking.
    pub(crate) fn key_up(&self) {
        self.speech_end_at.store(now_ms(), Ordering::Relaxed);
        *self.pointer.lock().unwrap_or_else(PoisonError::into_inner) = crate::desktop::cursor_pos();
    }

    /// A start without anything prepared; what was prepared stays for the final transcript.
    pub(crate) fn blank(&self) -> VoiceStart {
        VoiceStart {
            steering: Default::default(),
            separate_goal: false,
            early_run: false,
            already: None,
            speculative: None,
            pointer: None,
            prefetched: None,
            clocks: VoiceClocks::default(),
        }
    }

    /// The final transcript arrived: hand over what is ready and the voice clocks.
    pub(crate) fn take(&self) -> VoiceStart {
        let final_transcript_at = now_ms();
        let ready = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observation
            .take();
        let speech_end = self.speech_end_at.load(Ordering::Relaxed);
        let (prefetched, observation_ready_at) = match ready {
            Some((observation, at)) => (Some(observation), Some(at)),
            None => (None, None),
        };
        VoiceStart {
            steering: Default::default(),
            separate_goal: false,
            early_run: false,
            already: None,
            speculative: None,
            pointer: self
                .pointer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
            prefetched,
            clocks: VoiceClocks {
                observation_ready_at,
                speech_end_at: (speech_end != 0).then_some(speech_end),
                final_transcript_at: Some(final_transcript_at),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use skynet_core::fakes::FakePerceiver;
    use skynet_core::ir::ObsId;
    use skynet_core::mode::Mode;
    use skynet_core::model::Capabilities;
    use skynet_core::obs::UiTree;
    use skynet_models::FakeAdapter;

    use super::*;

    fn prefetcher(observations: usize) -> Prefetcher {
        let perceiver = FakePerceiver::new();
        for n in 0..observations {
            perceiver.push_observation(Observation::new(
                ObsId(n as u64 + 1),
                Mode::Background,
                UiTree::default(),
            ));
        }
        Prefetcher::new(
            Arc::new(perceiver),
            Arc::new(FakeAdapter::from_script(
                "fake:x",
                "done \"ok\"",
                Capabilities::default(),
                1,
            )),
            ObserveRequest {
                hwnd: None,
                include_frame: false,
            },
            tokio::runtime::Handle::current(),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn observation_is_ready_before_the_transcript() {
        let prefetcher = prefetcher(1);
        prefetcher.key_down();
        tokio::time::sleep(Duration::from_millis(50)).await;
        prefetcher.key_up();
        tokio::time::sleep(Duration::from_millis(5)).await;
        let start = prefetcher.take();
        assert_eq!(start.prefetched.map(|o| o.obs_id), Some(ObsId(1)));
        let clocks = start.clocks;
        let ready = clocks.observation_ready_at.unwrap();
        let end = clocks.speech_end_at.unwrap();
        let transcript = clocks.final_transcript_at.unwrap();
        assert!(ready <= end && end <= transcript, "{clocks:?}");
        // Taken once: the next transcript without a new key-down gets nothing.
        assert!(prefetcher.take().prefetched.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_hold_discards_the_old_observation() {
        let prefetcher = prefetcher(1);
        prefetcher.key_down();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Second hold: the fake has no second observation, so nothing new arrives.
        prefetcher.key_down();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let start = prefetcher.take();
        assert!(start.prefetched.is_none());
        assert!(start.clocks.speech_end_at.is_none(), "no key-up yet");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn speech_not_meant_for_skynet_never_reads_the_screen() {
        let prefetcher = prefetcher(2);
        prefetcher.warm();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(prefetcher.take().prefetched.is_none());
        // What was read for an expected sentence does not serve a later one.
        prefetcher.key_down();
        tokio::time::sleep(Duration::from_millis(50)).await;
        prefetcher.warm();
        assert!(prefetcher.take().prefetched.is_none());
    }
}
