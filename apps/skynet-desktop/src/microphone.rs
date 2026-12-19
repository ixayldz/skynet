use super::{Config, Desktop, INVALID, Result};
use skynet_audio::Mic;
use std::time::Duration;
use tokio::sync::Semaphore;

static PROBE: Semaphore = Semaphore::const_new(1);
const FAILED: &str = "Microphone unavailable";

impl<S> Desktop<S> {
    /// Explicit onboarding test. Only a signal flag crosses the desktop bridge.
    pub async fn test_microphone(&self) -> Result<bool> {
        let permit = PROBE.try_acquire().map_err(|_| FAILED)?;
        let paths = self.paths.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let device = Config::load(&paths)
                .map_err(|_| INVALID)?
                .audio
                .input_device;
            let mic = Mic::open(&device).map_err(|_| FAILED)?;
            // Fixed sample interval, independent of UI or network activity.
            std::thread::sleep(Duration::from_secs(2));
            let (samples, _) = mic.read_since(0);
            let failed = mic.failed();
            drop(mic);
            signal(&samples, failed)
        })
        .await
        .map_err(|_| FAILED)?
    }
}

fn signal(samples: &[f32], failed: bool) -> Result<bool> {
    if failed || samples.is_empty() || samples.iter().any(|v| !v.is_finite()) {
        return Err(FAILED);
    }
    // Require a 20 ms window above -50 dBFS RMS.
    Ok(samples
        .chunks_exact(320)
        .any(|frame| frame.iter().map(|x| x * x).sum::<f32>() > 320.0 * 1e-5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_signal_quiet_and_device_failure() {
        let mut samples = [0.001; 960];
        assert_eq!(signal(&samples, false), Ok(false));
        samples[320..640].fill(-0.01);
        assert_eq!(signal(&samples, false), Ok(true));
        assert_eq!(signal(&samples, true), Err(FAILED));
        assert_eq!(signal(&[], false), Err(FAILED));
        assert_eq!(signal(&[f32::NAN], false), Err(FAILED));
    }
}
