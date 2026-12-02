# Kabir: real audio pipeline device matrix

This is a repeatable hardware check, not a stub test. Run it after changes to
CPAL capture, resampling, buffering, or hotkey-to-capture wiring. Save the
terminal output and fill a run record for each available device/configuration.

## Commands

From the repository root, build once:

```powershell
cargo build --offline --manifest-path .\audio-engine\Cargo.toml
```

For each live-device row, run a five-second capture (use a unique dump path
only when you need to inspect audio):

```powershell
cargo run --offline --manifest-path .\audio-engine\Cargo.toml -- 5000
```

The start log reports negotiated sample rate, channels, and sample format as
“Default WASAPI input.” Record the actual selected device name from Windows
Settings > System > Sound > Input; CPAL 0.15's device-name lookup is avoided
because that API can panic inside its native property-store query. The final
log reports processed input frames, complete 20 ms
PCM chunks, and dropped input frames/chunks. For an end-to-end application
check, run the Tauri app, press and release Ctrl+Space, and confirm session
start/stop plus transcript/log behavior. WAVs contain microphone audio; keep
them local and remove them when no longer needed.

To repeat the resampler path using a recorded device fixture, replay the same
WAV through the production resampler and chunker:

```powershell
cargo run --offline --manifest-path .\audio-engine\Cargo.toml -- --wav-replay .\fixtures\device-capture.wav
```

Add `--wav-debug <new-output.wav>` only when the output audio is needed. The
debug dump is off by default and an existing path is never overwritten.

## Device matrix

Record the actual negotiated format from the start log; do not infer it from
the requested Windows format. A device is “not available” only when that
hardware/configuration is genuinely unavailable on the test machine.

| Case | Setup | Expected observation |
|---|---|---|
| No microphone | Disable/disconnect all input devices, then run live harness | Clear “no default microphone” or device-open error; no panic/hang. Restore the default device after the run. |
| Muted microphone | Select a microphone and mute it in hardware/Windows | Capture starts with negotiated device format; no callback drops expected; audio/transcript may be silent or empty. |
| USB headset | Select USB headset as Windows default input | Start/stop succeeds; log identifies device and native format; speak and verify non-empty replayable output. |
| Bluetooth headset | Select Bluetooth headset input (note Hands-Free vs Stereo profile) | Start/stop succeeds or reports a clear device/config error; record profile and negotiated native format. |
| 44.1 kHz mono | Select/configure a mono 44.1 kHz input | Log reports 44100 Hz, 1 channel; capture produces 20 ms PCM chunks without format rejection. |
| 44.1 kHz stereo | Select/configure a stereo 44.1 kHz input | Log reports 44100 Hz, 2 channels; capture downmixes to mono and produces chunks. |
| 48 kHz mono | Select/configure a mono 48 kHz input | Log reports 48000 Hz, 1 channel; capture produces chunks. |
| 48 kHz stereo | Select/configure a stereo 48 kHz input | Log reports 48000 Hz, 2 channels; capture downmixes to mono and produces chunks. |

For successful audible cases, speak continuously for five seconds and check
that the drop counters are zero. Any drops, startup delay, device error, or
unexpected channel/rate should be attached to the run record.

## Run record

Copy this block once per row/device:

```text
Date/time:
Windows version/build:
App commit:
Matrix case:
Device name and Bluetooth profile (if applicable):
Expected rate/channels:
Logged rate/channels/sample format:
Result (PASS / FAIL / NOT AVAILABLE):
Processed frames / PCM chunks / dropped input frames / dropped PCM chunks:
Audio or transcript observation:
Evidence path / issue:
```

No physical USB/Bluetooth/device-matrix result is implied by passing the
automated WAV replay test.
