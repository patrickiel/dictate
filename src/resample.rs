//! Windowed-sinc resampling to the engine's rate, continuous across calls.
use crate::protocol::SAMPLE_RATE;
use std::f64::consts::PI;

const TO: usize = SAMPLE_RATE as usize;

pub struct Resampler {
    from: usize,
    /// Output samples repeat their position between input samples after a while. Each
    /// of these positions has its own weights for the `2 * radius` samples around it.
    kernels: Vec<Vec<f64>>,
    radius: usize,
    /// Input that later output still needs, starting with sample number `base`.
    buffer: Vec<f32>,
    base: usize,
    /// The number of the next output sample.
    next: usize,
}

impl Resampler {
    pub fn new(from: u32) -> Self {
        let from = from as usize;
        let cutoff = (TO as f64 / from as f64).min(1.0) * 0.94;
        let radius = (16.0 / cutoff).ceil();
        let weight = |distance: f64| {
            let x = PI * distance * cutoff;
            let sinc = if x.abs() < 1e-10 { 1.0 } else { x.sin() / x };
            let window = 0.5 * (1.0 + (PI * distance / radius).cos());
            if distance.abs() < radius {
                cutoff * sinc * window
            } else {
                0.0
            }
        };
        let phases = TO / divisor(from, TO);
        let kernel = |phase| {
            let position = radius - 1.0 + phase as f64 / phases as f64;
            (0..2 * radius as usize)
                .map(|index| weight(position - index as f64))
                .collect()
        };
        Self {
            from,
            kernels: (0..phases).map(kernel).collect(),
            radius: radius as usize,
            buffer: Vec::new(),
            base: 0,
            next: 0,
        }
    }

    /// Returns the output that is certain so far, or with `finish` all that is left.
    pub fn process(&mut self, samples: &[f32], finish: bool) -> Vec<f32> {
        if self.from == TO {
            return samples.to_vec();
        }
        self.buffer.extend_from_slice(samples);
        let total = self.base + self.buffer.len();
        let length = (total * TO + self.from / 2) / self.from;
        let mut output = Vec::new();
        while self.next < length {
            let center = self.next * self.from / TO;
            if !finish && center + self.radius >= total {
                break;
            }
            let phase = self.next * self.from % TO / divisor(self.from, TO);
            let (mut sum, mut weights) = (0.0, 0.0);
            for (index, weight) in self.kernels[phase].iter().enumerate() {
                // The window reaches beyond both ends of the recording.
                let sample = (center + index + 1).checked_sub(self.radius + self.base);
                if let Some(sample) = sample.and_then(|sample| self.buffer.get(sample)) {
                    sum += *sample as f64 * weight;
                    weights += weight;
                }
            }
            output.push((sum / weights) as f32);
            self.next += 1;
        }
        let needed = (self.next * self.from / TO + 1).saturating_sub(self.radius);
        let done = needed.saturating_sub(self.base).min(self.buffer.len());
        self.buffer.drain(..done);
        self.base += done;
        output
    }
}

/// The greatest common divisor.
fn divisor(a: usize, b: usize) -> usize {
    if b == 0 { a } else { divisor(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resample(input: &[f32], from: u32) -> Vec<f32> {
        Resampler::new(from).process(input, true)
    }
    #[test]
    fn streaming_preserves_callback_boundaries_and_final_samples() {
        for rate in [16000, 44100, 48000, 96000] {
            let input: Vec<_> = (0..rate + 17).map(|i| (i as f32 * 0.018).sin()).collect();
            let expected = resample(&input, rate);
            let mut converter = Resampler::new(rate);
            let mut actual = Vec::new();
            for chunk in input.chunks(257) {
                actual.extend(converter.process(chunk, false));
            }
            actual.extend(converter.process(&[], true));
            assert_eq!(actual, expected, "sample rate {rate}");
            assert!(converter.buffer.len() < 200);
        }
    }
    fn tone(hz: f32) -> Vec<f32> {
        (0..48000)
            .map(|i| (std::f32::consts::TAU * hz * i as f32 / 48000.0).sin())
            .collect()
    }
    fn rms(audio: &[f32]) -> f32 {
        (audio.iter().map(|x| x * x).sum::<f32>() / audio.len() as f32).sqrt()
    }
    #[test]
    fn preserves_speech_band_and_rejects_aliases() {
        let speech = resample(&tone(1000.0), 48000);
        let alias = resample(&tone(12000.0), 48000);
        assert_eq!(speech.len(), 16000);
        assert!((rms(&speech[100..15900]) - 0.707).abs() < 0.01);
        assert!(rms(&alias[100..15900]) < 0.01);
    }
    #[test]
    fn supports_44100_and_empty_input() {
        let output = resample(&vec![0.25; 44100], 44100);
        assert_eq!(output.len(), 16000);
        assert!(output.iter().all(|v| (*v - 0.25).abs() < 1e-5));
        assert!(resample(&[], 48000).is_empty());
    }
}
