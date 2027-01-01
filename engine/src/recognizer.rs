use crate::protocol::{MAX_RECORD_SECONDS, MAX_SAMPLES, Reply, Request, SAMPLE_RATE};
use parakeet_rs::{
    ExecutionConfig, ParakeetUnified, ParakeetUnifiedHandle, Transcriber, UnifiedStreamingConfig,
};
use std::{path::Path, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// A Unified model: Nemotron Labs Unified (25 languages) for Dictate, or the
/// English-only Parakeet Unified, which the assistant app still runs.
pub struct Recognizer {
    model: ParakeetUnified,
    active: bool,
    total: usize,
    compute_ms: u64,
}

impl Recognizer {
    pub fn load(path: &Path, config: ExecutionConfig) -> Result<Self> {
        let model = ParakeetUnifiedHandle::load(path, Some(config))?;
        let mut streaming = UnifiedStreamingConfig::default();
        if model.is_multilingual() {
            // Half of the default. Each step computes it again, so this saves a quarter of the
            // work, and on 120 test sentences it made no more errors.
            streaming.left_context_secs = 2.8;
        }
        Ok(Self {
            model: ParakeetUnified::from_shared_with_streaming_config(&model, streaming)?,
            active: false,
            total: 0,
            compute_ms: 0,
        })
    }

    pub fn handle(&mut self, request: Request) -> Result<Reply> {
        let started = Instant::now();
        match request {
            Request::Language(language) => {
                self.model.set_target_lang(&language)?;
                Ok(Reply::Ready)
            }
            Request::Begin => {
                self.model.reset(); // Keeps the language.
                self.total = 0;
                self.compute_ms = 0;
                self.active = true;
                Ok(Reply::Ready)
            }
            Request::Audio(audio) if self.active => {
                if self.total + audio.len() > MAX_SAMPLES {
                    return Err(format!("Recording exceeds {MAX_RECORD_SECONDS} seconds").into());
                }
                self.total += audio.len();
                self.model.transcribe_chunk(&audio)?;
                self.compute_ms += started.elapsed().as_millis() as u64;
                Ok(Reply::Partial {
                    text: self.model.get_transcript().trim().to_owned(),
                })
            }
            Request::End if self.active => {
                if self.total > 0 {
                    // The runtime floors a final chunk to encoder frames. Pad to
                    // the next frame so even the last <80 ms is flushed.
                    let config = self.model.streaming_config();
                    let frame = config.chunk_samples() / config.chunk_encoder_frames();
                    let padding = frame_padding(self.total, frame);
                    if padding > 0 {
                        self.model.transcribe_chunk(&vec![0.0; padding])?;
                    }
                    self.model.flush()?;
                }
                self.active = false;
                self.compute_ms += started.elapsed().as_millis() as u64;
                Ok(Reply::Transcript {
                    text: self.model.get_transcript().trim().to_owned(),
                    milliseconds: self.compute_ms,
                })
            }
            Request::Audio(audio) => {
                // Retain the standalone utterance protocol for diagnostics.
                let result = self.model.transcribe_samples(audio, SAMPLE_RATE, 1, None)?;
                Ok(Reply::Transcript {
                    text: result.text.trim().to_owned(),
                    milliseconds: started.elapsed().as_millis() as u64,
                })
            }
            Request::End => Err("No active stream".into()),
        }
    }
}

fn frame_padding(total: usize, frame: usize) -> usize {
    (frame - total % frame) % frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finalization_preserves_subframe_audio_without_an_extra_full_frame() {
        for total in [0, 1, 1279, 1280, 1281, 8959, 8960, MAX_SAMPLES] {
            let padding = frame_padding(total, 1280);
            assert!(padding < 1280);
            assert_eq!((total + padding) % 1280, 0);
            assert_eq!(padding == 0, total % 1280 == 0);
        }
    }
}
