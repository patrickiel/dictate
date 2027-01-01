# Using Dictate

Everything in detail. For a quick start, see the [README](../README.md).

## Install

**Ubuntu** 24.04+ with GNOME on Wayland. On a fresh machine, install the build tools
once:

```bash
sudo apt install build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Then build, install, and start Dictate:

```bash
./scripts/build.sh --install
```

To install a build you already have, or one from the
[releases](https://github.com/patrickiel/dictate/releases), run
`sudo apt install ./dictate_<version>_amd64.deb`. Without root, extract
`dictate-<version>-linux-x86_64.tar.gz` into a writable folder and run `./dictate`.

**Windows** 10 or 11 (x64). Download the packages from the
[releases](https://github.com/patrickiel/dictate/releases) or [build](development.md#build) them,
then run `Dictate-<version>-Setup.exe`, which needs no administrator rights. Or
extract `Dictate-<version>-Portable.zip` into a writable folder and run `dictate.exe`.

What happens on first launch:

- **Model:** the original speech model (about 2.5 GB) downloads in a background
  process, is converted to INT8 on your computer (about 0.7 GB), and is then
  deleted. This needs about 3.2 GB of free space. The status shows the progress;
  interrupted downloads resume on the next start. After that, Dictate works
  offline. An update that converts more of the model goes on from the installed one,
  which takes seconds and needs no download.
- **Keyboard access** (Ubuntu): Wayland hides global shortcuts from apps, so Dictate
  reads physical keyboards through evdev and forwards unused keys through a virtual
  uinput keyboard. A udev `uaccess` rule grants the active desktop user access to
  keyboards, pointers, and `/dev/uinput`. The `.deb` installs it to
  `/usr/lib/udev/rules.d/70-dictate.rules`; the portable build offers **Grant
  keyboard access…** in the menu (polkit), which installs
  `/etc/udev/rules.d/70-dictate.rules` (same as
  `pkexec ./dictate --install-permissions`). Note that this lets any program
  running as you read keyboard input while you are logged in locally.
- **Start at login** is on by default and can be turned off in the settings.

Dictate runs in the background behind a microphone icon, which is red while
recording. On Ubuntu, its menu shows the status, the live preview, and the settings,
plus **Copy last transcript** and **Quit Dictate**; **Appearance…** opens a panel for the
look of the overlay, and the other on/off settings and the version number are under
**Settings**. On Windows, a click on the icon opens a small
window with all of this, and a right click offers copying and quitting.

## Usage

| Shortcut | Language |
| --- | --- |
| Ctrl+Space (either Ctrl) | English |
| Left Alt+Space | German |

These are the defaults. You can change both, and
[add more languages](#languages-and-hotkeys) with hotkeys of their own.

1. Press the hotkey, release it, and speak. Recording starts immediately and
   stays on; you can keep clicking.
2. Press **Enter** (including keypad Enter) to finish and insert the text, or
   **Escape** to discard the recording.

**Type words Dictate does not know.** Pause, type the word, and continue speaking;
it lands exactly where you paused, also at the beginning or end. While typing:

| Key | Effect |
| --- | --- |
| Space | Types a space, so you can type several words |
| Enter | Finishes the recording and inserts everything |
| Backspace | Deletes the last character, typed or spoken |
| Ctrl+Backspace or Alt+Backspace | Deletes the last word, typed or spoken |
| Escape | Removes the typed text; recording continues |

A cursor marks the end of the text. **Backspace** deletes from there, also words you
spoke; hold it to delete more, then speak or type to continue. Typing after deleting
continues exactly at the cursor; otherwise Dictate adds the space before a word.

Speaking again ends the typed text. Space never finishes a recording. While
recording, typing does not reach other apps, but shortcuts with Ctrl, Alt, or Super
(the Windows key) do. Typing follows the active keyboard layout, not input methods
such as Pinyin.

The hotkey and finish/abort keys are swallowed, so they never type a character or
newline or open the Alt+Space window menu. Ctrl, Alt, Shift, or Super alone, AltGr, combinations
with extra keys or held mouse buttons, virtual-device input, and presses while
Dictate is busy are ignored. Enter behaves normally outside recording.

Text goes to the window that is focused when you finish. It is kept for **Copy last
transcript** instead (and copied if automatic copying or Copy output is on) if
modifiers are still held, if recording stopped by itself after **180 seconds** or
because the microphone failed, or, on Windows, if another window is focused than at
the start. Windows also keeps apps that run as administrator out of reach: there,
shortcuts and inserting only work if Dictate runs as administrator too.

The model loads on first use and stays in RAM (about 0.8 GB) until Dictate exits.
Recording can start while it loads. Restart Dictate to reload it.

## Settings

All settings save immediately.

### Languages and hotkeys

Each language has a hotkey of its own, and there is no limit to how many you add. On
Ubuntu, they are under **Languages and hotkeys** in the menu; on Windows, in the window.

- **Add language:** choose the language, then press the hotkey for it.
  **Automatic**, the first choice, recognizes whichever language you speak, so one
  hotkey can serve them all. If it picks the wrong one, choose the language itself.
- **Change hotkey…** (**Hotkey…** on Windows): press the new one. Dictate waits for 10
  seconds, in which no key reaches other apps. **Escape** cancels.
- Choose another language for an existing hotkey, or **Remove** it. The last language
  stays.

A hotkey is one or more of Ctrl, left Alt, Shift, and Super (the Windows key) with one
other key, or a function key alone. Enter, Escape, Backspace, AltGr, and the lock keys
cannot be used. While Dictate runs, a hotkey no longer reaches other apps: Ctrl+Space,
for example, also completes code in many editors, so choose another one if you need it
there. The system keeps a few combinations for itself, such as Ctrl+Alt+Delete.

### Other settings

- **Text output:** **Paste** (default; Shift+Insert, also in terminals, then restores
  the previous clipboard), **Copy**, or **Type** (as key presses; on Ubuntu, it pastes
  instead if the active layout lacks a character). The status says so if the active
  app did not take the text, for example because it does not know Shift+Insert.
- **Microphone:** a specific one or **System default microphone**. A disconnected
  device produces an error rather than a fallback. If the microphone in use is
  muted, the status says so and **Unmute microphone** appears; Dictate never
  unmutes on its own.
- **Automatically copy to clipboard** (off): keep the transcript on the clipboard
  after pasting or typing. While off, pasting leaves the clipboard history as it
  was; extensions such as Clipboard Indicator see empty text. If the previous
  clipboard cannot be saved (over 32 MiB, on Windows 128 MiB), Paste leaves it alone
  and keeps the transcript for **Copy last transcript**.
- **Keep microphone open** (off): keeps the system's microphone indicator steady;
  idle audio is discarded.
- **Mute playback while recording** (off): restores the previous mute state on
  stop, errors, and exit.

### Appearance

On Ubuntu, **Appearance…** in the menu opens a small panel, and the overlay appears with a
sample text. Point at a skin or a colour to try it, and click to keep it; the sliders work
while you drag them. **Escape**, the × button, or starting a recording closes the panel.
Escape needs keyboard access, like the hotkeys. On Windows, these settings are in the
window, without a preview.

- **Recording overlay** (on): a steady, click-through screen tint while recording.
  It appears when the microphone delivers audio: from then on you are heard. On
  Ubuntu, a status bar shows your voice as a line, the recording time, how much CPU
  Dictate uses (in percent of one core), and the keys that finish or discard.
- **Show spoken text** (on): the latest six lines of the live transcript, centered
  on the primary monitor, or on Windows on the monitor with the focused window.
- **Show voice graph** (on, Ubuntu only): the line in the status bar moves with
  your voice. Without it, the line stays straight.
- **Skin** (Graphite, Ubuntu only): how the box with the text looks. Dark: Graphite,
  Midnight, Aubergine, Terminal (monospace letters), and Contrast (bold, black, white,
  and yellow). Light: Paper, Mist, Sepia, Note, and Blossom.
- **Skin opacity** (98%, Ubuntu only): lower values let you see what is behind the box.
  The text stays opaque, but is harder to read over other text.
- **Overlay opacity** (0%, no tint) and **Overlay colour** (black): the tint of the
  whole screen. On Ubuntu, the strip below the colours offers every other one. While you
  point at a colour, the tint is at least 20% strong, so you can see it.

### config.json

| Build | Model | `config.json` |
| --- | --- | --- |
| Writable folder (portable, or the Windows installer) | `models/` beside the app | beside the app |
| `.deb` (`/opt/dictate`) | `~/.local/share/dictate/models` | `~/.config/dictate` |
| Read-only folder on Windows | `%LOCALAPPDATA%\Dictate\models` | `%LOCALAPPDATA%\Dictate` |

The file appears with the first change of a setting. Edit it while Dictate is closed.
Defaults:

```json
{
  "config_version": 1,
  "languages": [
    { "language": "en", "hotkey": "Ctrl+Space" },
    { "language": "de-DE", "hotkey": "Alt+Space" }
  ],
  "microphone_id": null,
  "start_at_login": true,
  "keep_microphone_open": false,
  "mute_while_recording": false,
  "visual_feedback": true,
  "overlay_text": true,
  "overlay_graph": true,
  "skin": "graphite",
  "skin_opacity": 98,
  "recording_opacity": 0,
  "overlay_color": null,
  "threads": 4,
  "output": "paste",
  "auto_copy": false,
  "max_record_seconds": 180
}
```

- `languages`: each with a code such as `en`, `de-DE`, or `fr-FR`, and a hotkey such as
  `Ctrl+Alt+F`, `Super+Space`, or `F9`. Letters and signs mean the place of the key on a
  US keyboard, so `Ctrl+Y` is Ctrl+Z on a German one; the menu shows your own letters.
  The model knows Bulgarian, Croatian, Czech, Danish, Dutch, English, Estonian,
  Finnish, French, German, Greek, Hungarian, Italian, Latvian, Lithuanian, Maltese,
  Polish, Portuguese, Romanian, Russian, Slovak, Slovenian, Spanish, Swedish, and
  Ukrainian. `auto` is **Automatic** in the settings.
- `skin`: the name in lower case. `skin_opacity`: 0–100.
- `overlay_color`: `0xRRGGBB` as a number; `null` means black.
- `threads`: 1–64. `max_record_seconds`: 1–180.

Missing fields get defaults, and obsolete settings are dropped on the next save.
An old default limit of 120 seconds is upgraded to 180, and the former
`nemotron_language` becomes the second of the `languages`.
