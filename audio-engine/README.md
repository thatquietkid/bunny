# Audio Engine Commands

Run these commands from the repository root (`pill-bot`) in PowerShell or Command Prompt.

## Build

```powershell
cargo build --manifest-path .\audio-engine\Cargo.toml
```

## Run a live microphone capture

Capture from the default Windows audio device. Press Enter to stop:

```powershell
cargo run --manifest-path .\audio-engine\Cargo.toml
```

Capture for a fixed duration (milliseconds); this example records for 3 seconds:

```powershell
cargo run --manifest-path .\audio-engine\Cargo.toml -- 3000
```

The summary reports processed input frames, complete 20 ms PCM chunks delivered, and any dropped frames or chunks.

## Save a debug WAV

Add `--wav-debug` and an output path to save the captured audio as mono, 16 kHz, 16-bit PCM WAV. WAV writing is disabled unless this option is provided.

```powershell
cargo run --manifest-path .\audio-engine\Cargo.toml -- 8000 --wav-debug .\audio-engine\capture.wav
```

You can omit the duration to press Enter to stop:

```powershell
cargo run --manifest-path .\audio-engine\Cargo.toml -- --wav-debug .\audio-engine\capture.wav
```

WAV files contain microphone audio. Keep them local and remove them when they are no longer needed.

## Replay a recorded WAV through the real resampler

Replay an input WAV through the audio engine's real downmix/resample/chunk
path. Integer PCM from 8 to 32 bits and floating-point WAV input are accepted.
Input may use any channel count or sample rate supported by the resampler.

```powershell
cargo run --manifest-path .\audio-engine\Cargo.toml -- --wav-replay .\fixtures\device-capture.wav
```

The summary reports decoded/processed frames, 20 ms PCM chunks, and dropped
chunks. `--wav-debug <new-output.wav>` optionally saves the processed output
as mono 16 kHz 16-bit PCM; it remains off by default, and existing output
paths are never overwritten. Replay currently buffers the decoded WAV in
memory, so use short clips (roughly 30 seconds or less) for repeatable runs.

## Run the audio-engine tests

```powershell
cargo test --manifest-path .\audio-engine\Cargo.toml
```

## Check formatting and lints

```powershell
cargo fmt --manifest-path .\audio-engine\Cargo.toml -- --check
cargo clippy --manifest-path .\audio-engine\Cargo.toml --all-targets -- -D warnings
```

## Command-line options

- `[duration_ms]` (optional): live capture stops automatically after this many milliseconds. Without it, press Enter to stop.
- `--wav-debug <path>` (optional): save captured PCM as a WAV file at the given path.
- `--wav-replay <path>` (optional): replay a WAV through the production resampler; a live duration cannot be combined with this option.

The replay mode is an offline, repeatable test of WAV decoding, downmixing,
resampling, and PCM chunking. It does not replace the real-device checklist
at `docs/kabir-audio-device-matrix.md` or the Ctrl+Space regression checklist
at `docs/kabir-hotkey-conflict-checklist.md`.

The capture uses the default WASAPI microphone's native sample rate, channel count, and supported sample format. The engine converts and downmixes input to mono, then resamples it into 20 ms, 16 kHz mono signed 16-bit PCM chunks.
