#[path = "../../src/protocol.rs"]
mod protocol;
mod recognizer;

use parakeet_rs::ExecutionConfig;
use protocol::{Reply, Request};
use std::{io, path::PathBuf};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let model_dir = PathBuf::from(args.next().ok_or("Missing model directory")?);
    let threads: usize = args
        .next()
        .ok_or("Missing thread count")?
        .to_str()
        .ok_or("Invalid threads")?
        .parse()?;
    if !(1..=64).contains(&threads) {
        return Err("threads must be 1..64".into());
    }
    // Further arguments are ignored: the assistant app still passes a model kind
    // and language. Dictate sets the language for each recording instead.
    let environment = parakeet_rs::ort::init().build()?;
    let config = ExecutionConfig::new()
        .with_environment(environment)
        .with_intra_threads(threads)
        // Waiting threads would otherwise keep the CPU busy between two pieces of audio.
        .with_custom_configure(|session| Ok(session.with_intra_op_spinning(false)?));
    let mut model = recognizer::Recognizer::load(&model_dir, config)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    Reply::Ready.write(&mut output)?;
    while let Some(request) = Request::read(&mut input)? {
        let reply = match model.handle(request) {
            Ok(reply) => reply,
            Err(error) => Reply::Error {
                message: error.to_string(),
            },
        };
        reply.write(&mut output)?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        let message = error.to_string();
        let _ = Reply::Error { message }.write(io::stdout());
        eprintln!("{error}");
        std::process::exit(1);
    }
}
