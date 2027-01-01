//! The speech engine: one process for all languages, and a thread that talks to it.
use crate::{
    app::Event,
    config::{Config, Paths, model_path},
    platform::process,
    protocol::{Reply, Request},
};
use anyhow::{Context, Result, bail};
use std::{
    io::{BufReader, BufWriter},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
};

pub enum Job {
    /// Starts a recording: its number and language code.
    Begin(u64, String),
    /// More speech, as 16 kHz mono.
    Audio(Vec<f32>),
    /// The transcript was edited after the speech so far.
    Split,
    Finish,
    Cancel,
}

pub enum Outcome {
    /// The model is loaded.
    Ready,
    /// The recording, its segment between typed words, and the text in it so far.
    Speech(u64, usize, String),
    /// The recording is complete. The model needed this many milliseconds for it.
    Finished(u64, u64),
    /// The engine is gone.
    Failed(String),
}

/// A running engine. Dropping it ends the process.
pub struct Engine {
    process: Child,
    jobs: mpsc::Sender<Job>,
}

impl Engine {
    pub fn start(paths: &Paths, config: &Config, events: mpsc::Sender<Event>) -> Result<Self> {
        let executable = paths
            .app
            .join(format!("dictate-engine{}", std::env::consts::EXE_SUFFIX));
        if !executable.is_file() {
            bail!("Engine is not installed. Reinstall Dictate or run the build script.");
        }
        let mut command = Command::new(executable);
        command
            .arg(model_path(&paths.data))
            .arg(config.threads.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        process::end_with_app(&mut command);
        let mut process = command.spawn().context("Cannot start dictate-engine")?;
        let mut client = Client {
            input: BufWriter::new(process.stdin.take().unwrap()),
            output: BufReader::new(process.stdout.take().unwrap()),
        };
        let id = process.id();
        let (jobs, queue) = mpsc::channel();
        thread::spawn(move || {
            let publish = |outcome| {
                let _ = events.send(Event::Engine(id, outcome));
            };
            if let Err(error) = client.ready() {
                publish(Outcome::Failed(format!("Cannot load model: {error:#}")));
                return;
            }
            publish(Outcome::Ready);
            if let Err(error) = client.work(queue, publish) {
                publish(Outcome::Failed(format!("Transcription failed: {error:#}")));
            }
        });
        Ok(Self { process, jobs })
    }

    /// Tells the outcomes of this engine from those of one that failed before.
    pub fn id(&self) -> u32 {
        self.process.id()
    }

    /// Nobody notices when an idle engine ends.
    pub fn running(&mut self) -> bool {
        matches!(self.process.try_wait(), Ok(None))
    }

    /// If the engine has failed, its outcome says so.
    pub fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Client {
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Client {
    /// Each typed word starts a new segment, which is its own engine stream:
    /// continuing one stream across the pause sometimes lost the first word after it.
    fn work(&mut self, jobs: mpsc::Receiver<Job>, publish: impl Fn(Outcome)) -> Result<()> {
        let (mut recording, mut segment, mut milliseconds) = (0, 0, 0);
        let mut heard = String::new();
        for job in jobs {
            match job {
                Job::Begin(id, language) => {
                    self.send(Request::Language(language))?;
                    self.ready()?;
                    self.begin()?;
                    (recording, segment, milliseconds) = (id, 0, 0);
                    heard.clear();
                }
                Job::Audio(samples) if samples.is_empty() => {}
                Job::Audio(samples) => {
                    self.send(Request::Audio(samples))?;
                    let Reply::Partial { text } = self.reply()? else {
                        bail!("Unexpected streaming response");
                    };
                    if text != heard {
                        heard.clone_from(&text);
                        publish(Outcome::Speech(recording, segment, text));
                    }
                }
                Job::Split | Job::Finish => {
                    self.send(Request::End)?;
                    let Reply::Transcript {
                        text,
                        milliseconds: time,
                    } = self.reply()?
                    else {
                        bail!("Unexpected final response");
                    };
                    milliseconds += time;
                    publish(Outcome::Speech(recording, segment, text));
                    if matches!(job, Job::Finish) {
                        publish(Outcome::Finished(recording, milliseconds));
                    } else {
                        self.begin()?; // Keeps the language.
                        segment += 1;
                        heard.clear();
                    }
                }
                Job::Cancel => self.begin()?,
            }
        }
        Ok(())
    }

    /// Starts a new stream and forgets an unfinished one.
    fn begin(&mut self) -> Result<()> {
        self.send(Request::Begin)?;
        self.ready()
    }

    fn send(&mut self, request: Request) -> Result<()> {
        Ok(request.write(&mut self.input)?)
    }

    fn ready(&mut self) -> Result<()> {
        match self.reply()? {
            Reply::Ready => Ok(()),
            _ => bail!("Unexpected engine response"),
        }
    }

    fn reply(&mut self) -> Result<Reply> {
        match Reply::read(&mut self.output)? {
            Reply::Error { message } => bail!(message),
            reply => Ok(reply),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn start() -> (Engine, impl Fn() -> Outcome) {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/engine/target/release");
        let paths = Paths::installed(folder.into());
        let (events, outcomes) = mpsc::channel();
        let engine = Engine::start(&paths, &Config::default(), events).unwrap();
        let id = engine.id();
        let next = move || match outcomes.recv_timeout(Duration::from_secs(120)).unwrap() {
            Event::Engine(from, outcome) if from == id => outcome,
            _ => panic!("unexpected event"),
        };
        assert!(matches!(next(), Outcome::Ready));
        (engine, next)
    }

    #[test]
    #[ignore = "needs a release engine build and the installed model"]
    fn one_engine_serves_both_languages_and_recovers_from_cancel() {
        let (engine, next) = start();
        let silence = || Job::Audio(vec![0.0; 16_000]);
        for (recording, language) in [(1, "en"), (2, "de-DE"), (3, "en")] {
            for job in [
                Job::Begin(recording, language.into()),
                silence(),
                Job::Cancel,
                Job::Begin(recording, language.into()),
                silence(),
                silence(),
                Job::Finish,
            ] {
                engine.send(job);
            }
            assert!(
                matches!(next(), Outcome::Speech(id, 0, text) if id == recording && text.is_empty())
            );
            assert!(matches!(next(), Outcome::Finished(id, _) if id == recording));
        }
        engine.send(Job::Begin(4, "xx".into()));
        assert!(matches!(next(), Outcome::Failed(error) if error.contains("unknown language")));
    }

    /// Set DICTATE_TEST_SPEECH to a folder with 16 kHz mono PCM16 `a1.wav` ("Yesterday
    /// I deployed the new version to") and `a2.wav` ("and it was running much faster
    /// than before").
    #[test]
    #[ignore = "needs a release engine build, the installed model, and speech files"]
    fn split_speech_stays_in_order_and_loses_no_words() {
        let folder = std::env::var("DICTATE_TEST_SPEECH").expect("DICTATE_TEST_SPEECH");
        let speech = |name: &str| {
            let bytes = std::fs::read(format!("{folder}/{name}.wav")).unwrap();
            let start = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
            let samples = bytes[start..].as_chunks::<2>().0.iter();
            Job::Audio(
                samples
                    .map(|sample| i16::from_le_bytes(*sample) as f32 / 32768.0)
                    .collect(),
            )
        };
        let (engine, next) = start();
        for recording in [1, 2] {
            for job in [
                Job::Begin(recording, "en".into()),
                Job::Split, // A word typed before speaking.
                speech("a1"),
                Job::Split,
                Job::Split, // Two words in a row.
                speech("a2"),
                Job::Audio(vec![0.0; 16_000]),
                Job::Finish,
            ] {
                engine.send(job);
            }
            let mut segments = vec![String::new(); 4];
            loop {
                match next() {
                    Outcome::Speech(id, segment, text) if id == recording => {
                        segments[segment] = text;
                    }
                    Outcome::Finished(id, _) if id == recording => break,
                    Outcome::Failed(error) => panic!("{error}"),
                    _ => panic!("unexpected outcome"),
                }
            }
            eprintln!("{segments:?}");
            assert_eq!(segments[0], "");
            assert!(segments[1].trim().ends_with("the new version to"));
            assert_eq!(segments[2], "");
            assert!(segments[3].contains("running much faster than before"));
            assert!(segments[3].to_lowercase().starts_with("and it was"));
        }
    }
}
