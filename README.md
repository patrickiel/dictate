<div align="center">

# Dictate

**Dictation you can type into.**

Speak, and your words appear. When a name comes out wrong, fix it on the keyboard<br>
and keep talking, all in the same recording. For Ubuntu and Windows, entirely on your computer.

[**Download**](https://github.com/patrickiel/dictate/releases/latest) ·
[Watch with sound](docs/demo.mp4) ·
[Guide](docs/guide.md)

<img src="docs/demo.webp" width="100%" alt="Someone dictates a message. Dictate misspells the name Siobhan, so they delete it, type it, keep talking, type a web address, and press Enter. The finished text appears in the message.">

</div>

## Why type while you dictate?

Every speech model has words it can't know: your colleague's name, a product, a web
address. Usually you finish dictating first and then hunt for the mistakes. With Dictate, you
fix them the moment you see them:

- **Wrong word?** Ctrl+Backspace deletes it. Type the right one.
- **Hard to say?** Don't say it. Pause, type it, and speak on.
- **Changed your mind?** Hold Backspace to delete what you said, then say it differently.

Typed words land exactly where you paused, with the spaces around them added for you.

## Use it

| Press | To |
| --- | --- |
| **Ctrl+Space** | dictate in English |
| **Left Alt+Space** | dictate in German |
| your own hotkey | dictate in [any of 25 languages](docs/guide.md#languages-and-hotkeys), as many as you like, or let it detect the language |
| any letters | type a word into the text |
| **Backspace**, **Ctrl+Backspace** | delete the last character or word, spoken or typed |
| **Enter** | finish and insert the text where your cursor is |
| **Esc** | undo the typing, or discard the recording |

## Install

Get the file for your system from the
[latest release](https://github.com/patrickiel/dictate/releases/latest).

**Ubuntu** 24.04 or later, with GNOME on Wayland: download the `.deb`, then run

```bash
sudo apt install ./dictate_*_amd64.deb
```

**Windows** 10 or 11 (x64): run `Dictate-…-Setup.exe`. It needs no administrator rights.

There are portable versions for both. On the first start, Dictate downloads its speech model
once (about 2.5 GB; keep 3.2 GB free). After that, it works offline.

## Good to know

- **Private.** Your voice is processed on your computer and never saved or uploaded.
- **Light.** No graphics card needed. The model uses about 0.8 GB of memory, and about half a
  processor core while you speak (on a Ryzen 7 7700X).
- **Works in your apps.** The text is pasted where your cursor is, and your clipboard is
  restored afterwards.
- **Keyboard access on Ubuntu.** Wayland has no global shortcuts for apps like this, so Dictate
  reads the keyboard directly. The permission it installs also lets other programs you run
  read it. [Details](docs/guide.md#install)
- **Windows** shows your live text in a simpler display than the one in the video.

## More

- [Guide](docs/guide.md): all settings, keys and special cases
- [Development](docs/development.md): build, test, and how it works
- [Verification](VERIFICATION.md): what was tested, and what wasn't

Dictate is open source under the [MIT license](LICENSE). The speech model has its own terms.

Speech recognition by [NVIDIA Nemotron-Labs Unified ASR](https://huggingface.co/nvidia/nemotron-labs-unified-asr-0.6b),
run with [parakeet-rs](https://github.com/altunenes/parakeet-rs); see
[MODEL-NOTICE.txt](MODEL-NOTICE.txt). The video shows Dictate's real display and recognition
with a synthetic voice, in a drawn message window.
