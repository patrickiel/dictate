"""Run the packaged real engine on a supplied 16 kHz mono PCM16 WAV twice.

No microphone access or network. Example:
  python tests/inference.py target/test-speech.wav --expect "local speech recognition test"
"""
import argparse
import json
import pathlib
import re
import struct
import subprocess
import time
import wave


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wav", type=pathlib.Path, nargs="?")
    parser.add_argument("--model", type=pathlib.Path, help="Model folder (default: the one in dist)")
    parser.add_argument("--language", default="en", help="Language code, or empty for the English-only Parakeet Unified")
    parser.add_argument("--stream", action="store_true")
    parser.add_argument("--expect-partial", help="Require these words in a partial before each stream ends")
    parser.add_argument("--silence-seconds", type=int, default=2, help="Duration of a digital-silence fixture (1..180)")
    parser.add_argument("--leading-silence-seconds", type=int, default=0, help="Prepend silence to exercise late speech near the recording limit")
    check = parser.add_mutually_exclusive_group(required=True)
    check.add_argument("--expect")
    check.add_argument("--silence", action="store_true", help="Test two digital-silence frames without a WAV")
    args = parser.parse_args()
    if args.expect_partial and not args.stream:
        parser.error("--expect-partial requires --stream")
    if not 1 <= args.silence_seconds <= 180 or not 0 <= args.leading_silence_seconds <= 179:
        parser.error("Fixture durations must fit within 180 seconds")
    root = pathlib.Path(__file__).resolve().parents[1]
    if args.silence:
        pcm = bytes(16000 * 2 * args.silence_seconds)
    else:
        if args.wav is None or not args.expect.strip():
            parser.error("Supply a WAV and a non-empty expected phrase, or use --silence")
        with wave.open(str(args.wav), "rb") as source:
            assert (source.getframerate(), source.getnchannels(), source.getsampwidth()) == (16000, 1, 2)
            pcm = source.readframes(source.getnframes())
    pcm = bytes(16000 * 2 * args.leading_silence_seconds) + pcm
    samples = [value[0] / 32768.0 for value in struct.iter_unpack("<h", pcm)]
    assert 0 < len(samples) <= 16000 * 180
    def frame(audio):
        return struct.pack("<I", len(audio)) + struct.pack(f"<{len(audio)}f", *audio)

    if args.stream:
        frames = bytearray()
        expected_events = ["ready"]
        # Abort an active utterance by beginning again, as the app does on Esc.
        frames += struct.pack("<I", 0)
        expected_events.append("ready")
        for offset in range(0, min(len(samples), 32000), 1337):
            frames += frame(samples[offset:min(offset + 1337, 32000)])
            expected_events.append("partial")
        # Include an empty third utterance to verify reset and finalization.
        for audio in (samples, samples, []):
            frames += struct.pack("<I", 0)
            expected_events.append("ready")
            # Deliberately avoid aligning transport frames to model chunks.
            for offset in range(0, len(audio), 1337):
                frames += frame(audio[offset:offset + 1337])
                expected_events.append("partial")
            frames += struct.pack("<I", 0xFFFFFFFF)
            expected_events.append("transcript")
        payload = bytes(frames)
    else:
        payload = frame(samples) * 2
        expected_events = ["ready", "transcript", "transcript"]
    if args.language:
        code = args.language.encode()
        payload = struct.pack("<II", 0xFFFFFFFE, len(code)) + code + payload
        expected_events.insert(1, "ready")
    model = args.model or root / "dist/models/nemotron-labs-unified"
    started = time.perf_counter()
    process = subprocess.run(
        [str(root / "dist/dictate-engine"), str(model), "4"],
        input=payload, capture_output=True, timeout=300,
    )
    stderr = process.stderr.decode("utf-8", errors="replace")
    assert process.returncode == 0, f"Engine exited {process.returncode}: {stderr}"
    replies = [json.loads(line) for line in process.stdout.decode("utf-8").splitlines()]
    assert [reply["event"] for reply in replies] == expected_events, replies
    transcripts = [reply for reply in replies if reply["event"] == "transcript"]
    normalize = lambda text: re.sub(r"[^a-z0-9 ]", "", text.lower())
    for reply in transcripts[:2]:
        assert reply["event"] == "transcript", reply
        if args.silence:
            assert not reply["text"].strip(), reply
        else:
            assert normalize(args.expect) in normalize(reply["text"]), reply
    assert transcripts[0]["text"] == transcripts[1]["text"], "Decoder state leaked between requests"
    if args.stream:
        assert not transcripts[2]["text"], "Reset leaked tokens into an empty utterance"
        utterances = []
        partials = []
        for reply in replies:
            if reply["event"] == "ready":
                partials = []
            elif reply["event"] == "partial":
                partials.append(reply["text"])
            elif reply["event"] == "transcript":
                utterances.append(partials)
                partials = []
        for partials in utterances[:2]:
            if args.silence:
                assert all(not text.strip() for text in partials), "Silence produced partial speech"
            elif args.expect_partial:
                assert any(normalize(args.expect_partial) in normalize(text) for text in partials), \
                    "Expected live text was not published before finalization"
    print(json.dumps({
        "passed": True,
        "model": model.name,
        "language": args.language or "English (fixed)",
        "streaming": args.stream,
        "partial_replies": sum(reply["event"] == "partial" for reply in replies),
        "nonempty_partial_replies": sum(reply["event"] == "partial" and bool(reply["text"].strip()) for reply in replies),
        "input": "digital silence" if args.silence else str(args.wav),
        "audio_seconds": len(samples) / 16000,
        "requests": transcripts,
        "total_seconds_including_model_load": round(time.perf_counter() - started, 3),
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
