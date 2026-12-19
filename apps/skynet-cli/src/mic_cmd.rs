//! `skynet mic list` and `skynet mic record` (manual microphone check, `docs/08-AUDIO.md` §1).

use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use skynet_audio::{Mic, SAMPLE_RATE, encode_wav, input_devices};
use skynet_core::config::Config;
use skynet_core::paths::Paths;

use crate::{EnvironmentError, UsageError};

/// Longest recording `skynet mic record` allows (the ring buffer holds 30 s).
const MAX_SECONDS: u64 = 30;

pub fn list() -> anyhow::Result<()> {
    let devices = input_devices().map_err(|e| EnvironmentError(e.to_string()))?;
    if devices.is_empty() {
        println!("no microphones found");
    }
    for name in devices {
        println!("{name}");
    }
    Ok(())
}

pub fn record(seconds: u64, out: &Path, device: Option<&str>) -> anyhow::Result<()> {
    if seconds == 0 || seconds > MAX_SECONDS {
        return Err(UsageError(format!("--seconds must be 1..={MAX_SECONDS}")).into());
    }
    let device = match device {
        Some(device) => device.to_owned(),
        None => {
            let paths = Paths::discover()?;
            Config::load(&paths)
                .map_err(|e| UsageError(e.to_string()))?
                .audio
                .input_device
        }
    };
    let mic = Mic::open(&device).map_err(|e| EnvironmentError(e.to_string()))?;
    eprintln!(
        "recording {seconds} s from `{}` ({} Hz → {SAMPLE_RATE} Hz mono); speak now",
        mic.device(),
        mic.device_rate()
    );
    let start_pos = mic.position();
    let started = Instant::now();
    let total = Duration::from_secs(seconds);
    while started.elapsed() < total {
        std::thread::sleep(Duration::from_millis(100));
        let level = mic.level();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bars = ((level * 4.0).sqrt() * 30.0).min(30.0) as usize;
        eprint!("\r[{:<30}] {:.3}", "#".repeat(bars), level);
        let _ = std::io::stderr().flush();
        if mic.failed() {
            break;
        }
    }
    eprintln!();
    let (samples, dropped) = mic.read_since(start_pos);
    drop(mic);
    if dropped > 0 {
        eprintln!("warning: {dropped} samples were overwritten");
    }
    std::fs::write(out, encode_wav(&samples, SAMPLE_RATE))?;
    #[allow(clippy::cast_precision_loss)]
    let secs = samples.len() as f32 / SAMPLE_RATE as f32;
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "wrote {} ({secs:.1} s, peak {peak:.2}); the microphone is closed",
        out.display()
    );
    if peak < 0.01 {
        eprintln!("warning: almost silent; check the microphone and its Windows privacy setting");
    }
    Ok(())
}
