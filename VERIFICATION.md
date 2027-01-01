# Verification

What was tested beyond the unit tests, newest first. Statements about the removed
GNOME Shell extension and about code that is gone were dropped.

## Not verified

- **Ubuntu:** the current version with a physical keyboard, a real microphone, and a
  person speaking, including whether key clicks are recognized as speech; monitors with
  different scaling; installing, upgrading, and removing the `.deb` with `apt`.
- **Windows:** the real engine, a real microphone, a complete run of
  `scripts\build.ps1`, Windows 10, and several monitors.

Known limit: when the Windows audio service restarts during a recording, playback stays
muted. Dictate reports it.

## Pasting into many apps on Windows (2027-01-01, after build 0.1.46)

In a Windows 11 virtual machine with real key events, the clipboard history (Win+V) turned
on, and a program that stands in for the engine. After every paste, the text was in the app,
and the clipboard and its history were as before.

- **Editors and text fields:** Notepad, VS Code, Edge, Chrome, the Run dialog, and a Windows
  Forms window. Shift+Insert, pressed by hand, also works in WPF, when renaming a file in
  Explorer, and in the search of the Start menu.
- **Terminals:** Command Prompt, PowerShell, Node, and bash in the classic console; Command
  Prompt, PowerShell, and Git Bash in Windows Terminal; bash and `cat` in the window of Git
  Bash (mintty); the terminals of VS Code and den 0.51.2.
- Before, Dictate pressed Ctrl+V. Node and bash in the classic console and `cat` in mintty
  did not get the text, although the status said so. Shift+Insert does not reach Node in the
  classic console either, so Dictate uses the Paste command of its menu there.
- Before, an app that was busy for 800 ms got the previous clipboard instead of the text.
  Now apps that were busy for 300, 800, and 1500 ms got the text.
- With a dialog open in Notepad, the status says that the text was not taken, and the
  clipboard is given back after 3 seconds.
- A picture and a list of files on the clipboard came back. Ctrl+V 0.9 seconds after the
  dictation pasted the previous clipboard. Two dictations in a row were both inserted.
- With "Automatically copy to clipboard", the text was inserted and stayed on the clipboard.
- Known limit: in a window that runs as administrator, Windows keeps the hotkey from Dictate.
- Not verified: vim and ssh, other terminals such as PuTTY, Alacritty, and WezTerm, and
  Office.

## Pasting without a trace (2027-01-01, after build 0.1.45)

- **Ubuntu**, in separate headless GNOME 50 sessions with Clipboard Indicator 74: pasting
  into GTK 4, GTK 3 on X11, Chrome, Ptyxis, VTE, and Ghostty inserted the text, and the
  clipboard and its history were as before.
- With GNOME made to hang for 50 to 1500 ms around a paste, 18 pastes left nothing in the
  history. Before, a hang of 100 ms was enough for the transcript to get there.
- Text copied in an app that Clipboard Indicator excludes stays out of the history. Before,
  giving the clipboard back put it there.
- The terminal den 0.51.1 does not know Shift+Insert. The status says that the text was not
  taken, and the clipboard is given back after 3 seconds. With the key added in den, pasting
  works in its terminals and text fields.
- The whole app pasted into an editor and into both versions of den, with the real engine
  and synthetic speech from a virtual microphone.
- **Windows 11** (in a virtual machine, before the change above): with the clipboard history (Win+V)
  turned on, a pasted transcript did not appear in it, while a normal copy that was replaced
  after 450 ms did.
- Known limit: if Dictate is killed after a paste, GNOME has no copy of the clipboard, which
  is then empty. Quitting keeps it.

## Appearance panel on Ubuntu (2027-01-01, after build 0.1.44)

- The whole app ran in separate headless GNOME 50 sessions with 1920x1080, 1366x768, and
  3840x2160 at 200%. The panel was opened from the tray menu over D-Bus and used with
  GNOME's own pointer: pointing at skins and colours changed the overlay and saved nothing,
  clicks and the ends of slider drags were saved, and × closed it. The screenshots were
  looked at.
- With the panel open, Dictate used 1 to 2% of one core, and nothing after it was closed.
  Drawing the panel takes about 4 ms, or 15 ms at 200%.
- `overlay_on_a_real_desktop` closes the panel for a recording, which then looks as usual.
- Not verified: Escape and a hotkey closing the panel in the whole app (the sandbox has no
  keyboard; unit tests cover Escape), and the panel with several monitors.

## Skins for the box on Ubuntu (2027-01-01, after build 0.1.41)

- In a separate headless GNOME 50 session, `overlay_on_a_real_desktop` showed all ten skins
  at 90% opacity, and the screenshots were looked at.
- Graphite looks as before: in 270 pictures at 1x to 3x scale, the colour values differ from
  the former code by at most 1 of 255, and only at the round corners.
- Not verified: choosing a skin and then recording in the whole app, low opacities over real
  windows, and the other fonts that Terminal uses when Ubuntu Sans Mono is missing.

## Any number of languages with their own hotkeys (2027-01-01, after build 0.1.41)

- **Ubuntu:** the whole app ran in a sandbox with the real engine and model, synthetic
  speech from a virtual microphone, its menu used over D-Bus, and keys from a script in
  place of the evdev listener. Checked: an old configuration; adding French, changing
  hotkeys and languages, removing all but the last; refused keys, a hotkey in use, Escape,
  and the 10 seconds running out; French with Super+G, German with F9, and English with
  Ctrl+Space were each recognized in their language.
- **Windows 11** (in a virtual machine, with real key events and a program that stands in
  for the engine): the same settings in the window; Shift+Win+G started French without
  opening the Start menu. The test of the window passed.
- Typing into the Windows 11 Notepad once gave "nn" for "en", while the transcript in
  Dictate was right. The code that types is unchanged; the cause was not looked into.
- With 2 cores, 4 threads took 0.18 s per second of speech and 2 threads 0.16 to 0.18 s,
  so 4 stays the default. Measured on a Ryzen 7 7700X limited to 2 cores.
- Automatic detection (`auto`) did practically as well as the chosen language on 18 short
  synthetic sentences in English, German, French, Spanish, Italian, and Polish. One French
  sentence gave no text either way, and a longer one only with `auto`. Not verified: real
  voices, the other languages, and changing the language within a recording.
- Not verified: hotkeys with Super on a real GNOME desktop, where they must not open the
  overview; hotkeys with Alt+Shift or Ctrl+Shift on Windows when these also switch the
  keyboard layout; the notifications on Ubuntu; the accuracy of the other languages.

## Less CPU and memory (2027-01-01, after build 0.1.39)

- The weights that come from convolutions are INT8 now, too. Compared on this PC (Ryzen 7
  7700X, busy with other programs) with 120 FLEURS recordings, streamed: 65 of 1214 German
  words were wrong (64 before) and 53 of 1247 English ones (55 before). CPU time per second
  of speech went from 0.60 to 0.47 s in German and from 0.54 to 0.43 s in English, memory
  of the engine from 1.05 to 0.82 GB, loading the model from 1.3 to 0.9 s.
- `--install-resources` gave identical files from a fresh download and from the model that
  was installed before; the second took 6 seconds and no network.
- With 2.24 or 1.68 instead of 2.8 seconds of context, English got worse (56 and 61 words
  wrong), so it stays. One thread for the decoder saved nothing.
- The overlay draws the same pictures, compared by checksum, with a third of the CPU time
  (about 15% to 5% of a core while speaking, at 2x scale in Xvfb).
- Typing takes 1 ms per character instead of 2. In a virtual machine, a reader could pause
  for 30 ms, at least as long as before, without losing letters.
- Not verified: typing a long text into real apps, also into one that hangs for a moment on
  Ubuntu 24.04, and the speed on processors without VNNI.

## One box with a status bar on Ubuntu (2027-01-01, after build 0.1.34)

- `overlay_on_a_real_desktop` ran in a separate headless GNOME 50 session, with
  screenshots every 0.05 seconds: the voice line moves, a new line of text makes the box
  taller in many small steps within 0.3 seconds, and nothing is left on the screen
  afterwards.
- The voice line, which shows only the sound of the moment, was looked at with recorded
  speech and added room noise at 1x and 2x scale, loud and quiet. It
  does not move with imitated key presses; real ones were not recorded.
- After each recording the box is made anew: with every frame of that session saved, the
  text of a discarded recording no longer appears when the next one starts.
- Less CPU work: FLEURS sentences (60 German, 60 English) had 119 of 2461 words wrong with
  2.8 seconds of context and 120 with the former 5.6.
- The Windows code was only checked with clippy, and looks as before.
- Not verified: the whole app with a real microphone, including how far the line moves
  with a quiet one.

## Simplified code on both platforms (2026-12-31, after build 0.1.25)

- Old and new version behaved the same in 126,600 random steps through the shared key
  logic, in 3,600 on evdev and uinput keyboards in a virtual machine, in nine request
  sequences to the real engine, and in the resampler. One difference is intended: Caps
  Lock goes off when its key is released, as in other apps.
- All ignored tests passed on Ubuntu, and on Windows 11 those that need no engine.
- **Ubuntu:** the whole app ran with the real engine and model in a separate GNOME 50
  session, with synthetic speech from a virtual microphone and key events from a
  script. Checked: live text, typed words, corrections, German, discarding; pasting,
  typing, and copying, with the clipboard given back, also when Dictate quits at once;
  muted playback; a muted, missing, and unplugged microphone, and none at all; restarts
  of the sound server and of Xwayland; the time limit; an engine killed during and
  between recordings, and a killed app; quitting from the menu, over D-Bus, and by
  signal; a first launch without network; old settings; the overlay after changes of its
  colour and opacity. It did not wake up while idle, and 66 recordings left memory,
  threads, and open files unchanged.
- **Windows 11** (build 26100, in a virtual machine): the whole app ran with real key
  events, a silent sound card, and a program that stands in for the engine. Checked:
  shortcuts, also after keys were released in an administrator's window; typed words,
  discarding; pasting and typing, with the clipboard given back (also copied files, a
  large picture, and while another program uses the clipboard); all settings; the tray
  icon, also after Explorer restarts; a muted, missing, unplugged, and forbidden
  microphone; a new default microphone during and between recordings; no playback
  device; a killed engine; the lock screen; restarting the audio service and Windows
  during a muted recording; starting at login; 150% scaling; a first launch without
  network; installing, upgrading during a muted recording, uninstalling while Dictate
  runs. 40 recordings left memory, threads, and handles unchanged.
- `scripts/build.sh` built both packages in a sandbox, and the app from the `.deb` ran
  there from its read-only folder. `tests/build.ps1` passed in Windows PowerShell 5.1.

## Tray icon, own overlay, and faster start (2026-12-31, builds 0.1.19 to 0.1.24)

- The ignored tests `overlay_on_a_real_desktop` and
  `records_16_khz_mono_from_a_live_source_and_detects_bad_names` passed in the real
  session (three monitors, 10848x3840 together).
- Temporary timing tests on this PC, under heavy load from other programs: showing
  the overlay took 180-245 ms when its windows were created for each recording, and
  12-31 ms with prepared windows (75 ms the first time, before its glyphs were also
  loaded ahead). The first audio from a sleeping USB microphone came after about
  70 ms, instead of 150-160 ms with the previous chunk size.

## Typed words while recording (2026-12-31)

- Splitting by restarting the model stream was compared with continuing one stream
  after added silence, on nine synthetic English phrases with several pauses (about
  27 splits). Continuing lost or changed the first word after 3 splits; restarting
  after none, but it always capitalizes that word. German was not compared.

## One model for both languages (2026-12-30)

- Nemotron-Labs Unified ASR 0.6B replaces Parakeet Unified EN and Nemotron 3.5.
  Compared on this PC (Ryzen 7 7700X, CPU only, streaming, INT8) with 50 evenly
  spaced FLEURS test recordings per language: German word errors 13.6% -> 8.2%
  (sentences without numbers 9.7% -> 7.0%), English 6.8% -> 6.7% (a tie, give or
  take about 1.5 points). With 4 threads, CPU time per second of speech went from
  0.5 s to 1.0 s in German and from 1.3 s to 0.9 s in English; the final flush
  takes about 0.3 to 0.5 s.
- `src/convert.rs` produced the same weights, bit for bit, as ONNX Runtime's
  `quantize_dynamic` (MatMul only, per channel, INT8), which was used for the
  comparison above. Two conversions gave identical files, now pinned.
- A real `--install-resources` run resumed a 2.3 GB partial download from Hugging
  Face at the pinned revision, converted, verified, and deleted the original. A
  second run only checked the files.
- The release engine alternated English and German in one process with repeatable
  text and about 1.17 GB resident memory, and rejected an unknown language. Started
  the way the assistant app does, it still ran the older English-only model.

## Ubuntu port (2026-10-25, build 0.1.2)

- Ubuntu 26.04, GNOME Shell 50.1 (Wayland), PipeWire 1.6. The engine links ONNX Runtime
  statically and depends only on libc and libstdc++ at runtime.
- `--smoke-test` listed the default plus four real microphones (monitors excluded) and
  read the playback mute state.
- `tests/inference.py` with the English-only model: silence (2 s, and a 180-second
  stream) gave no text; streaming the public whisper.cpp `samples/jfk.wav` gave partials
  containing "fellow Americans" and the complete sentence twice; interrupted and empty
  streams returned no stale text.
