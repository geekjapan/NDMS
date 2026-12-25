// SPDX-License-Identifier: AGPL-3.0-only

use crate::{CHANNELS, MAX_ERROR, PCM_BYTES, Result, regular_file_metadata};
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path};

const CHANNEL_NAMES: [&str; CHANNELS] = ["left", "right"];

#[derive(Clone, Copy, Serialize)]
pub struct Peak {
    pub frame: usize,
    pub value: f32,
}

#[derive(Serialize)]
struct Difference {
    frame: usize,
    channel: &'static str,
    baseline: f32,
    candidate: f32,
    absolute_error: f64,
}

pub fn read_pcm_bytes(path: &Path, kind: &str) -> Result<Vec<u8>> {
    let metadata = regular_file_metadata(path)?;
    let file =
        File::open(path).map_err(|error| format!("{kind} PCM {}: {error}", path.display()))?;
    if metadata.len() != PCM_BYTES as u64 {
        return Err(length_error(kind, metadata.len()));
    }
    let mut bytes = Vec::with_capacity(PCM_BYTES);
    file.take((PCM_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() != PCM_BYTES {
        return Err(length_error(kind, bytes.len() as u64));
    }
    Ok(bytes)
}

fn length_error(kind: &str, actual: u64) -> Box<dyn std::error::Error> {
    format!("{kind} PCM length: expected {PCM_BYTES} bytes, got {actual}").into()
}

pub fn decode_pcm(bytes: &[u8], kind: &str) -> Result<Vec<f32>> {
    bytes
        .chunks_exact(4)
        .enumerate()
        .map(|(index, bytes)| {
            let sample = f32::from_le_bytes(bytes.try_into().unwrap());
            if !sample.is_finite() {
                let frame = index / CHANNELS;
                let channel = CHANNEL_NAMES[index % CHANNELS];
                return Err(format!(
                    "{kind} PCM has a non-finite sample at frame {frame}, channel {channel}"
                )
                .into());
            }
            Ok(sample)
        })
        .collect()
}

pub fn peaks(pcm: &[f32]) -> [Peak; CHANNELS] {
    let mut maxima = [Peak {
        frame: 0,
        value: 0.0,
    }; CHANNELS];
    for (frame, samples) in pcm.chunks_exact(CHANNELS).enumerate() {
        for (&value, peak) in samples.iter().zip(&mut maxima) {
            if value.abs() > peak.value.abs() {
                *peak = Peak { frame, value };
            }
        }
    }
    maxima
}

pub fn compare(baseline: &[f32], candidate: &[f32], report: &mut Value) -> Result<()> {
    let baseline_peaks = peaks(baseline);
    let candidate_peaks = peaks(candidate);
    let mut first_mismatch = None;
    let mut max_error = 0.0_f64;
    for (index, (&baseline, &candidate)) in baseline.iter().zip(candidate).enumerate() {
        let absolute_error = (f64::from(baseline) - f64::from(candidate)).abs();
        max_error = max_error.max(absolute_error);
        if absolute_error > MAX_ERROR && first_mismatch.is_none() {
            first_mismatch = Some(Difference {
                frame: index / CHANNELS,
                channel: CHANNEL_NAMES[index % CHANNELS],
                baseline,
                candidate,
                absolute_error,
            });
        }
    }
    report["comparison"] = json!({
        "candidate_peaks": candidate_peaks,
        "maximum_absolute_error": max_error,
        "maximum_allowed_absolute_error": MAX_ERROR,
        "first_out_of_tolerance": first_mismatch,
    });

    for ((reference, candidate), channel) in baseline_peaks
        .into_iter()
        .zip(candidate_peaks)
        .zip(CHANNEL_NAMES)
    {
        if candidate.value == 0.0 {
            return Err(format!(
                "candidate channel {channel} is silent; expected peak at frame {}",
                reference.frame
            )
            .into());
        }
        if candidate.frame != reference.frame {
            return Err(format!(
                "candidate peak moved in channel {channel}: expected frame {}, got {}",
                reference.frame, candidate.frame,
            )
            .into());
        }
    }
    if let Some(mismatch) = first_mismatch {
        return Err(format!(
            "candidate difference exceeds {MAX_ERROR} at frame {}, channel {}",
            mismatch.frame, mismatch.channel,
        )
        .into());
    }
    Ok(())
}

#[cfg(all(test, not(debug_assertions)))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "measure the optimized comparator separately with --release -- --ignored --nocapture"]
    fn comparator_time() {
        use std::time::{Duration, Instant};

        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/offline128.f32le"),
        )
        .unwrap();
        let times: Vec<_> = (0..=20)
            .map(|_| {
                let started = Instant::now();
                let samples = decode_pcm(&bytes, "calibration").unwrap();
                let mut report = json!({});
                compare(&samples, &samples, &mut report).unwrap();
                let elapsed = started.elapsed();
                assert_eq!(report["comparison"]["maximum_absolute_error"], 0.0);
                elapsed
            })
            .collect();
        let maximum = times[1..].iter().max().unwrap();
        println!(
            "comparator processing, cold: {:?}, warm maximum: {:?}",
            times[0], maximum
        );
        assert!(times.iter().all(|time| *time <= Duration::from_millis(50)));
    }
}
