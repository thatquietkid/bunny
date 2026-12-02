# Kabir Real-Pipeline Harness Implementation Plan

> **For agentic workers:** Use `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox syntax for tracking.

**Goal:** Finish the repository work through Kabir’s scope: publish the real audio boundary, enable repeatable WAV replay through the production resampler, and provide repeatable manual device/hotkey regression procedures.

**Architecture:** Keep the production CPAL callback and resampler path authoritative. Add WAV replay to the existing audio-engine CLI by feeding decoded WAV frames through the same bounded ring and worker; add no microphone/STT mocks. Document the actual queues/drop policies and checklists for physical-device and application-conflict validation.

**Tech Stack:** Rust 2024, CPAL, rubato, rtrb, hound, PowerShell/manual QA documentation.

**Spec:** User-provided M2/Kabir work split in the conversation.

## Global Constraints

- CPAL WASAPI default-device capture uses its native sample rate, channel count, and sample format.
- The callback must remain allocation-free, lock-free, and non-blocking; input overflow drops the newest whole mono frame.
- Output is mono 16 kHz signed 16-bit little-endian in complete 20 ms / 320-sample chunks.
- WAV debug output stays disabled unless explicitly requested; replay must exercise the real resampler, not an STT stub.
- Only deliverables through Kabir’s scope are included; Gagana’s stress/performance measurements are excluded.

## Review Focus

- Unsupported or malformed replay WAVs must fail clearly without panicking.
- Replay channel conversion and sample-rate conversion must preserve frame alignment and generate exact complete output chunks.
- WAV output paths must not be silently overwritten.
- The device matrix and hotkey checklist must distinguish runnable checks from results that require physical hardware/manual observation.
- Production capture queue behavior must be documented from code and remain consistent with the implementation.

## File Structure

- `audio-engine/src/main.rs`: real microphone run and replay command-line modes, with optional PCM WAV debug output.
- `audio-engine/src/lib.rs`: reusable native-rate mono-frame conversion and production worker path.
- `audio-engine/Cargo.toml` / `audio-engine/Cargo.lock`: WAV reader dependency.
- `src-tauri/src/capture_contract.rs`: runtime state-machine control/event interface only; remove unused pre-pipeline `InputFrame` placeholder.
- `docs/audio-thread-boundary.md`: queue capacities, drop/backpressure rules, and callback boundary.
- `docs/kabir-audio-device-matrix.md`: real-device test matrix and run record template.
- `docs/kabir-hotkey-conflict-checklist.md`: repeatable Ctrl+Space conflict regression checklist.
- `audio-engine/README.md`: live capture and WAV replay usage.

### Task 1: Replace placeholder frame contract with live boundary documentation

**Files:**
- Modify: `src-tauri/src/capture_contract.rs`
- Create: `docs/audio-thread-boundary.md`

- [x] Remove unused `InputFrame`, `INPUT_QUEUE_CAPACITY`, and `MAX_CALLBACK_SAMPLES`; retain `CaptureControl`, `CaptureEvent`, and `CapturePort`.
- [x] Document actual callback→ring, resampler→PCM sink, PCM pump→STT bridge, control, and event channel capacities, drop rules, and backpressure behavior.
- [x] Verify with `cargo test --manifest-path src-tauri/Cargo.toml` and `rg` that the removed placeholder has no consumers.

### Task 2: Add repeatable WAV replay through the production resampler

**Files:**
- Modify: `audio-engine/Cargo.toml`, `audio-engine/Cargo.lock`
- Modify: `audio-engine/src/main.rs`, `audio-engine/src/lib.rs`, `audio-engine/README.md`

- [x] Add CLI behavior tests first for invalid options and replay format validation.
- [x] Add `--wav-replay <input.wav>` mode supporting integer PCM and float WAV formats accepted by `hound`; downmix frames into an offline SPSC ring and invoke the production resampler/PCM chunker.
- [x] Reuse the normal sink, report frames/chunks/drops, and permit an optional `--wav-debug <output.wav>` without overwriting an existing file.
- [x] Keep the current live microphone mode and default-off WAV dump behavior.
- [x] Run the focused tests, all audio-engine tests, formatting, and clippy.

### Task 3: Add Kabir’s real-device and hotkey regression procedures

**Files:**
- Create: `docs/kabir-audio-device-matrix.md`
- Create: `docs/kabir-hotkey-conflict-checklist.md`
- Modify: `audio-engine/README.md`

- [x] Define a repeatable run procedure using the live microphone harness and replay harness.
- [x] Include no microphone, muted, USB, Bluetooth, 44.1/48 kHz, mono/stereo cases with observable expected outcomes and a place to record device, OS, date, and evidence.
- [x] Include a fixed manual Ctrl+Space test checklist with contexts where it should fire and likely conflicts, without claiming untested OS/application behavior.
- [x] Run local script/build/test checks available in this environment; report physical-device cases as pending if no such devices are attached. A live 1.5-second capture attempt exited with Windows `STATUS_INVALID_HANDLE` before returning device/session details; physical matrix remains unverified.

### Task 4: Whole-scope verification and review

- [x] Run all affected Rust tests plus formatting and lint checks.
- [x] Inspect the complete diff, preserve unrelated pre-existing changes, and complete one independent code review; review findings were resolved and regression-tested.
- [x] Commit and push the scoped changes to the current branch after verification and review passed.
