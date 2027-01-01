# Developing Dictate

Requirements live in [spec.md](../spec.md) and [AGENTS.md](../AGENTS.md); spec changes
need user approval.

## Build

**Ubuntu** 24.04+ x86_64 with Rust 1.92+ (rustup) and `build-essential`:

```bash
./scripts/build.sh            # --install: also install the .deb and start it
                              # --offline: use cached dependencies only
./dist/dictate                # or run the build without installing
```

**Windows** 10/11 x64 with Rust 1.92+ (rustup, MSVC) and the Visual Studio C++ build
tools. Inno Setup is downloaded if it is missing.

```powershell
.\scripts\build.ps1               # -Offline: use cached dependencies only
.\dist\dictate.exe                # or run the build without installing
```

Both scripts quit a running Dictate, build both executables, refresh `dist/`, and
write the packages for users to `releases/`. Nothing is uploaded. Each build bumps
the version counter in `.build-version`; keep that file when cleaning `target`.
`ort-sys` downloads ONNX Runtime and links it statically. Linux packages need at
least the Ubuntu version they were built on.

**GitHub** (`.github/workflows/build.yml`) tests and builds the packages for both
platforms on every push to `main`, and on demand:

```bash
gh workflow run build.yml                 # add --ref <branch> for another branch
gh run download <run id>                  # the packages, kept for 7 days
```

## Release

Type `/release` in Claude Code. It proposes the version and the notes, and after your
yes pushes a tag `v<version>`. GitHub then builds that version on Ubuntu 24.04 and
Windows and publishes it under Releases.

## How it works

- `src/app.rs` decides what happens. The shortcuts, the microphone, the engine, and
  the tray icon send it events. `src/linux` and `src/windows` give the shared code the
  same interface to each platform, and `engine/` is a program of its own.
- `src/hotkey.rs` knows the languages and hotkeys, `src/keyboard.rs` decides what each
  key does. Both use Linux key codes, also on Windows.
- Audio stays in RAM, as 16 kHz mono. It comes from the PulseAudio protocol (served
  by PipeWire) or WASAPI. No recordings or transcript history are saved.
- The model runs on the CPU in one persistent local ONNX engine process
  (`dictate-engine`) for all languages; the language is set for each recording.
- Every 0.56 seconds, the model gets the new audio with 2.8 seconds before it.
- The engine also runs the older English-only Parakeet Unified model for the
  assistant app (`apps/assistant`), from `models/unified`. Dictate itself no longer
  downloads that model.
- The download and the converted model are pinned in `assets/resources.json` and
  checked by SHA-256 and size. `src/convert.rs` does the conversion: weights of
  matrix multiplications become INT8, also those that come from convolutions; everything
  else stays as published. See
  [MODEL-NOTICE.txt](../MODEL-NOTICE.txt) for provenance and licenses.
- A typed word closes the current speech segment, and the speech after it is a new
  one. The model starts every segment with a capital; Dictate lowercases common
  English and German function words there and leaves other words as recognized.
- Shortcuts, typing, and transcription stay fast while background jobs load the CPU.
  On Ubuntu, Dictate's systemd user scope gets the highest CPU weight and no swap:
  the `app-gnome-dictate-<pid>.scope` that GNOME puts it in, or else its own
  `app-dictate-<pid>.scope`. On Windows, its processes have a raised priority.
- On Ubuntu, the tray icon uses the StatusNotifierItem protocol. The overlay and the
  clipboard work through Xwayland, because GNOME gives Wayland apps no way to do
  either in the background. The active keyboard layout comes from GNOME's settings,
  and `libxkbcommon` (part of GNOME) turns key codes into characters.
- Nothing polls while idle; the key listener sleeps until input arrives.

## Checks

```bash
cargo test
cargo clippy --all-targets -- -D warnings
# The Windows code, from Ubuntu with gcc-mingw-w64-x86-64:
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
cargo test --manifest-path engine/Cargo.toml
cargo test -- --ignored       # live desktop, audio, engine, and model; see each test
bash tests/build.sh           # Windows: .\tests\build.ps1
./dist/dictate --smoke-test
python3 tests/inference.py --silence
python3 tests/inference.py --language de-DE --stream --silence
```

The Python checks are optional test tools, not app dependencies. See
[VERIFICATION.md](../VERIFICATION.md) for results and what is still unverified.
