//! The speech model, which is downloaded and converted once in a separate process.
use crate::{app::Event, config::model_path, convert, platform::process};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const MANIFEST: &str = include_str!("../assets/resources.json");
const NOTICE: &str = include_str!("../MODEL-NOTICE.txt");
const NOTICE_FILE: &str = "MODEL-NOTICE.txt";
/// Written last, once everything is verified.
const MARKER: &str = "resources-installed.json";
/// Everything the converter reads and writes, deleted once it succeeds.
const WORK_FOLDER: &str = "conversion";
pub const INSTALL_ARGUMENT: &str = "--install-resources";

/// Pinned downloads. The `sources` are converted and then deleted. The first source and
/// the first converted file are the model; the others belong to it.
#[derive(PartialEq, Serialize, Deserialize)]
struct Manifest {
    repository: String,
    revision: String,
    folder: String,
    files: Vec<Resource>,
    sources: Vec<Resource>,
    converted: Vec<Resource>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Resource {
    name: String,
    size: u64,
    sha256: String,
}

/// Whether the model is installed. Checksums were verified then, so ordinary launches
/// only look at the files.
pub fn ready(base: &Path) -> bool {
    ready_for(base, MANIFEST)
}

fn ready_for(base: &Path, expected: &str) -> bool {
    let manifest: Manifest = serde_json::from_str(expected).unwrap();
    let marker = fs::read(base.join(MARKER)).unwrap_or_default();
    let model = model_path(base);
    let mut files = manifest.files.iter().chain(&manifest.converted);
    serde_json::from_slice::<Manifest>(&marker).is_ok_and(|installed| installed == manifest)
        && files.all(|file| has_size(&model.join(&file.name), file.size))
        && model.join(NOTICE_FILE).is_file()
}

/// Installs the model in a separate process, which ends with the app and then goes on at
/// the next launch.
pub fn install(base: &Path, events: mpsc::Sender<Event>) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg(INSTALL_ARGUMENT)
        .arg(base)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    process::end_with_app(&mut command);
    let mut installer = command
        .spawn()
        .context("Cannot start the resource downloader")?;
    let output = installer.stdout.take().unwrap();
    thread::spawn(move || {
        let mut last = "Resource setup failed. Restart Dictate to retry.".to_string();
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            last.clone_from(&line);
            let _ = events.send(Event::ResourceProgress(line));
        }
        let installed = installer.wait().is_ok_and(|status| status.success());
        let result = if installed { Ok(()) } else { Err(last) };
        let _ = events.send(Event::ResourcesInstalled(result));
    });
    Ok(())
}

/// Entry point of `dictate --install-resources <folder>`. Prints its progress, and why it
/// failed as the last line.
pub fn run_installer(base: &Path) -> Result<()> {
    let mut progress = |line| println!("{line}");
    prepare(base, MANIFEST, &mut progress, &download, &convert::convert)
        .inspect_err(|error| println!("Setup failed: {error:#}"))
}

fn has_size(path: &Path, size: u64) -> bool {
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.len() == size)
}

fn checksum(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = BufReader::with_capacity(1 << 20, File::open(path)?);
    io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn verified(path: &Path, file: &Resource) -> bool {
    has_size(path, file.size) && checksum(path).is_ok_and(|checksum| checksum == file.sha256)
}

/// Both report their progress in percent.
type Fetch = dyn Fn(&str, &Path, u64, &mut dyn FnMut(u64)) -> Result<()>;
type Convert = dyn Fn(&Path, &Path, &mut dyn FnMut(u64)) -> Result<()>;

fn prepare(
    base: &Path,
    manifest: &str,
    progress: &mut dyn FnMut(String),
    fetch: &Fetch,
    convert: &Convert,
) -> Result<()> {
    let manifest: Manifest = serde_json::from_str(manifest)?;
    let model = model_path(base);
    let work = model.join(WORK_FOLDER);
    fs::create_dir_all(&model)
        .context("Cannot create the model folder; use a writable app folder")?;
    for file in &manifest.files {
        obtain(&manifest, file, &model, progress, fetch)?;
    }
    let converted = |folder: &Path| {
        let mut files = manifest.converted.iter();
        files.all(|file| verified(&folder.join(&file.name), file))
    };
    progress("Checking the converted model...".into());
    if !converted(&model) {
        fs::create_dir_all(&work)?;
        let name = &manifest.converted[0].name;
        let convert = |source: &Path, progress: &mut dyn FnMut(String)| {
            let mut report = in_steps(10, |percent| {
                progress(format!(
                    "Converting the model for this computer: {percent}%"
                ));
            });
            convert(source, &work.join(name), &mut report)
        };
        // An older version converted less of the model. Going on from there gives the same
        // files without another download.
        let installed = model.join(name);
        let upgraded = installed.is_file() && {
            check_space(&manifest.converted, &work)?;
            convert(&installed, progress).is_ok() && converted(&work)
        };
        if !upgraded {
            check_space(manifest.sources.iter().chain(&manifest.converted), &work)?;
            for file in &manifest.sources {
                obtain(&manifest, file, &work, progress, fetch)?;
            }
            convert(&work.join(&manifest.sources[0].name), progress)?;
            ensure!(
                converted(&work),
                "The converted model is not as expected. Restart Dictate to retry."
            );
        }
        for file in &manifest.converted {
            fs::rename(work.join(&file.name), model.join(&file.name))?;
        }
    }
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    fs::write(model.join(NOTICE_FILE), NOTICE)?;
    fs::write(base.join(MARKER), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

/// Reports a percentage only when it reaches the next step.
fn in_steps(step: u64, mut report: impl FnMut(u64)) -> impl FnMut(u64) {
    let mut last = None;
    move |percent| {
        let percent = percent / step * step;
        if last.replace(percent) != Some(percent) {
            report(percent);
        }
    }
}

/// Downloads one pinned file into `folder` unless it is already there.
fn obtain(
    manifest: &Manifest,
    file: &Resource,
    folder: &Path,
    progress: &mut dyn FnMut(String),
    fetch: &Fetch,
) -> Result<()> {
    let name = &file.name;
    let target = folder.join(name);
    progress(format!("Checking {name}..."));
    if verified(&target, file) {
        return Ok(());
    }
    let partial = folder.join(format!("{name}.partial"));
    if !verified(&partial, file) {
        if partial.metadata().is_ok_and(|info| info.len() >= file.size) {
            fs::remove_file(&partial)?;
        }
        let megabytes = file.size.div_ceil(1 << 20);
        progress(format!("Downloading {name} ({megabytes} MB)..."));
        let url = format!(
            "https://huggingface.co/{}/resolve/{}/{}/{name}",
            manifest.repository, manifest.revision, manifest.folder
        );
        let mut report = in_steps(5, |percent| {
            progress(format!("Downloading {name}: {percent}%"));
        });
        fetch(&url, &partial, file.size, &mut report)?;
        if !verified(&partial, file) {
            let _ = fs::remove_file(&partial);
            bail!("Checksum mismatch for {name}. Restart Dictate to retry.");
        }
    }
    fs::rename(&partial, &target)?;
    Ok(())
}

/// The original model needs several gigabytes until it is converted.
fn check_space<'a>(files: impl IntoIterator<Item = &'a Resource>, work: &Path) -> Result<()> {
    let present: u64 = fs::read_dir(work)?
        .filter_map(|entry| Some(entry.ok()?.metadata().ok()?.len()))
        .sum();
    let total: u64 = files.into_iter().map(|file| file.size).sum();
    let needed = total.saturating_sub(present);
    ensure!(
        process::free_space(work).is_none_or(|free| free >= needed),
        "Not enough disk space: preparing the model needs {} MB free. Free some space and restart Dictate.",
        needed.div_ceil(1 << 20)
    );
    Ok(())
}

/// Tries a few times. What was downloaded stays, also for the next launch.
fn download(url: &str, partial: &Path, size: u64, progress: &mut dyn FnMut(u64)) -> Result<()> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        // A lost connection would otherwise wait forever.
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into();
    let mut result = transfer(&agent, url, partial, size, progress);
    for _ in 0..3 {
        if result.is_err() {
            thread::sleep(Duration::from_secs(2));
            result = transfer(&agent, url, partial, size, progress);
        }
    }
    result.context(
        "Download interrupted. Restart Dictate to resume; an internet connection is needed only for setup",
    )
}

/// Goes on where an earlier transfer stopped.
fn transfer(
    agent: &ureq::Agent,
    url: &str,
    partial: &Path,
    size: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let present = partial.metadata().map_or(0, |info| info.len());
    let range = format!("bytes={present}-");
    let mut response = agent.get(url).header("Range", range).call()?;
    let (mut file, mut written) = match response.status().as_u16() {
        206 => {
            let mut options = OpenOptions::new();
            (options.create(true).append(true).open(partial)?, present)
        }
        // This server sends only whole files.
        _ => (File::create(partial)?, 0),
    };
    let mut reader = response.body_mut().with_config().limit(u64::MAX).reader();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        written += count as u64;
        progress(written * 100 / size);
    }
    ensure!(written >= size, "the transfer ended early");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // SHA-256 of "abc" and "ABC".
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const UPPER: &str = "b5d4045c3f466fa91fe2cc6abe79232a1a57cdf104f7a26e716e0a1e2789df78";

    fn fixture(name: &str) -> (PathBuf, PathBuf, String) {
        let base = std::env::temp_dir().join(format!("dictate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let model = model_path(&base);
        fs::create_dir_all(model.join(WORK_FOLDER)).unwrap();
        let file =
            |name: &str, sha256: &str| serde_json::json!({"name":name,"size":3,"sha256":sha256});
        let manifest = serde_json::json!({
            "repository":"fixture/model","revision":"a".repeat(40),"folder":"onnx",
            "files":[file("tokenizer", ABC)],
            "sources":[file("encoder", ABC)],
            "converted":[file("encoder.int8", UPPER)],
        })
        .to_string();
        (base, model, manifest)
    }

    fn uppercase(source: &Path, target: &Path, progress: &mut dyn FnMut(u64)) -> Result<()> {
        fs::write(target, fs::read(source)?.to_ascii_uppercase())?;
        progress(100);
        Ok(())
    }

    fn fetch_abc(url: &str, partial: &Path, size: u64, _: &mut dyn FnMut(u64)) -> Result<()> {
        assert!(url.starts_with("https://huggingface.co/fixture/model/resolve/aaaa"));
        assert!(url.contains("/onnx/"));
        assert!(fs::read(partial).unwrap_or_default().len() < size as usize);
        fs::write(partial, b"abc")?;
        Ok(())
    }

    #[test]
    fn installer_reuses_verified_files_offline_and_publishes_completion() {
        let (base, model, manifest) = fixture("reuse");
        fs::write(model.join("tokenizer"), b"abc").unwrap();
        fs::write(model.join("encoder.int8"), b"ABC").unwrap();
        // Left behind when a previous run stopped just before its cleanup.
        fs::write(model.join(WORK_FOLDER).join("encoder"), b"abc").unwrap();
        let offline: &Fetch = &|_, _, _, _| panic!("network used for verified files");
        let unused: &Convert = &|_, _, _| panic!("converted a verified model");
        prepare(&base, &manifest, &mut |_| {}, offline, unused).unwrap();
        assert!(ready_for(&base, &manifest));
        assert!(!model.join(WORK_FOLDER).exists());
        assert!(model.join(NOTICE_FILE).metadata().unwrap().len() > 0);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn installer_downloads_converts_and_deletes_the_original() {
        let (base, model, manifest) = fixture("convert");
        // Same-size corruption is repaired and a partial download resumed.
        fs::write(model.join("tokenizer"), b"abd").unwrap();
        fs::write(model.join(WORK_FOLDER).join("encoder.partial"), b"a").unwrap();
        let mut lines = Vec::new();
        let mut progress = |line| lines.push(line);
        prepare(&base, &manifest, &mut progress, &fetch_abc, &uppercase).unwrap();
        assert_eq!(fs::read(model.join("tokenizer")).unwrap(), b"abc");
        assert_eq!(fs::read(model.join("encoder.int8")).unwrap(), b"ABC");
        assert!(!model.join(WORK_FOLDER).exists());
        assert!(lines.iter().any(|line| line.ends_with("100%")));
        assert!(ready_for(&base, &manifest));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_model_from_an_older_version_is_converted_further_without_a_download() {
        let (base, model, manifest) = fixture("upgrade");
        fs::write(model.join("tokenizer"), b"abc").unwrap();
        fs::write(model.join("encoder.int8"), b"Abc").unwrap();
        let offline: &Fetch = &|_, _, _, _| panic!("network used for an upgrade");
        prepare(&base, &manifest, &mut |_| {}, offline, &uppercase).unwrap();
        assert_eq!(fs::read(model.join("encoder.int8")).unwrap(), b"ABC");
        assert!(!model.join(WORK_FOLDER).exists());
        assert!(ready_for(&base, &manifest));
        // Anything else is replaced.
        fs::write(model.join("encoder.int8"), b"xyz").unwrap();
        prepare(&base, &manifest, &mut |_| {}, &fetch_abc, &uppercase).unwrap();
        assert!(ready_for(&base, &manifest));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn unexpected_conversion_is_rejected_but_keeps_the_download() {
        let (base, model, manifest) = fixture("unexpected");
        let wrong: &Convert = &|_, target, _| Ok(fs::write(target, b"xyz")?);
        let error = prepare(&base, &manifest, &mut |_| {}, &fetch_abc, wrong).unwrap_err();
        assert!(error.to_string().contains("not as expected"));
        assert!(!ready_for(&base, &manifest));
        assert!(!model.join("encoder.int8").exists());
        let source = model.join(WORK_FOLDER).join("encoder");
        assert_eq!(fs::read(source).unwrap(), b"abc");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn installer_rejects_corrupt_downloads_without_publishing() {
        let (base, model, manifest) = fixture("corrupt");
        let corrupt: &Fetch = &|_, partial, _, _| Ok(fs::write(partial, b"xyz")?);
        let error = prepare(&base, &manifest, &mut |_| {}, corrupt, &uppercase).unwrap_err();
        assert!(error.to_string().contains("Checksum mismatch"));
        assert!(!model.join("tokenizer.partial").exists());
        assert!(!ready_for(&base, &manifest));
        let interrupted: &Fetch = &|_, partial, _, _| {
            fs::write(partial, b"a").unwrap();
            bail!("Download interrupted")
        };
        let result = prepare(&base, &manifest, &mut |_| {}, interrupted, &uppercase);
        assert!(result.is_err());
        // Interrupted transfers keep their data for resumption.
        assert_eq!(fs::read(model.join("tokenizer.partial")).unwrap(), b"a");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn missing_disk_space_is_reported_before_downloading() {
        let (base, _, manifest) = fixture("space");
        let manifest = manifest.replace(
            &format!("\"name\":\"encoder\",\"sha256\":\"{ABC}\",\"size\":3"),
            &format!(
                "\"name\":\"encoder\",\"sha256\":\"{ABC}\",\"size\":{}",
                1u64 << 60
            ),
        );
        let fetch: &Fetch = &|url, partial, size, progress| {
            assert!(url.ends_with("/tokenizer"), "downloaded without space");
            fetch_abc(url, partial, size, progress)
        };
        let error = prepare(&base, &manifest, &mut |_| {}, fetch, &uppercase).unwrap_err();
        assert!(error.to_string().contains("Not enough disk space"));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn readiness_requires_verified_marker_complete_files_and_matching_pins() {
        let (base, model, manifest) = fixture("ready");
        let marker = base.join(MARKER);
        assert!(!ready_for(&base, &manifest));
        fs::write(&marker, &manifest).unwrap();
        assert!(!ready_for(&base, &manifest));
        fs::write(model.join("tokenizer"), b"abc").unwrap();
        fs::write(model.join("encoder.int8"), b"ABC").unwrap();
        fs::write(model.join(NOTICE_FILE), b"notice").unwrap();
        assert!(ready_for(&base, &manifest));
        fs::write(model.join("encoder.int8"), b"AB").unwrap();
        assert!(!ready_for(&base, &manifest));
        fs::write(model.join("encoder.int8"), b"ABC").unwrap();
        // The marker of a build with other models triggers a new setup.
        fs::write(&marker, r#"{"unified":{},"nemotron":{}}"#).unwrap();
        assert!(!ready_for(&base, &manifest));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn manifest_pins_every_file_and_matches_the_engine() {
        let manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(manifest.revision.len(), 40);
        let mut installed = Vec::new();
        for file in manifest.files.iter().chain(&manifest.converted) {
            installed.push(file.name.as_str());
        }
        for file in (manifest.files.iter())
            .chain(&manifest.converted)
            .chain(&manifest.sources)
        {
            assert_eq!(file.sha256.len(), 64);
            assert!(!file.name.contains('/') && !file.name.starts_with('.'));
        }
        installed.sort();
        assert_eq!(
            installed,
            [
                "decoder_joint.onnx",
                "encoder.int8.onnx",
                "encoder.int8.onnx.data",
                "tokenizer.model"
            ]
        );
    }
}
