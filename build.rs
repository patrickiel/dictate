use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=DICTATE_BUILD_VERSION");
    let version = env::var("DICTATE_BUILD_VERSION")
        .unwrap_or_else(|_| env::var("CARGO_PKG_VERSION").unwrap());
    let mut parts: Vec<u16> = version
        .split('.')
        .map(|part| part.parse().expect("Numeric build version"))
        .collect();
    assert!(
        (3..=4).contains(&parts.len()),
        "Build version must have 3 or 4 components"
    );
    parts.resize(4, 0);
    let numeric_version = parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    println!("cargo:rustc-env=DICTATE_BUILD_VERSION={version}");
    println!("cargo:rerun-if-changed=assets/icon-window.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut candidates = Vec::new();
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        candidates.push(PathBuf::from(bin).join("x64/rc.exe"));
    }
    if let Some(program_files) = env::var_os("ProgramFiles(x86)") {
        let bin = PathBuf::from(program_files).join("Windows Kits/10/bin");
        if let Ok(entries) = fs::read_dir(bin) {
            let mut versions: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("x64/rc.exe"))
                .collect();
            versions.sort();
            versions.reverse();
            candidates.extend(versions);
        }
    }
    let Some(compiler) = candidates.into_iter().find(|path| path.is_file()) else {
        println!(
            "cargo:warning=Windows resource compiler unavailable; executable icon skipped, tray icons remain embedded."
        );
        return;
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = out.join("icon.rc");
    let resource = out.join("icon.res");
    let icon =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("assets/icon-window.ico");
    fs::write(
        &source,
        format!(
            "1 ICON \"{}\"\n\
             1 VERSIONINFO\nFILEVERSION {numeric_version}\nPRODUCTVERSION {numeric_version}\n\
             FILEOS 0x40004\nFILETYPE 1\nBEGIN\n\
             BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904B0\"\nBEGIN\n\
             VALUE \"FileDescription\", \"Dictate local dictation\\0\"\n\
             VALUE \"FileVersion\", \"{version}\\0\"\n\
             VALUE \"ProductName\", \"Dictate\\0\"\n\
             VALUE \"ProductVersion\", \"{version}\\0\"\nEND\nEND\n\
             BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x0409, 1200\nEND\nEND\n",
            icon.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let status = Command::new(compiler)
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg(&source)
        .status()
        .expect("Run Windows resource compiler");
    assert!(status.success(), "Cannot compile Dictate icon resource");
    println!("cargo:rustc-link-arg-bin=dictate={}", resource.display());
}
