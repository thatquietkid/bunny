# Audio thread boundary

This records the live pipeline currently implemented by `audio-engine` and the
Tauri capture adapter. It is the contract for changes to the hotkey/session or
audio pipeline. Do not change a capacity or drop rule without updating this
document and the corresponding regression coverage.

## Real-time callback

- CPAL opens the Windows WASAPI default input device in its native sample rate,
  channel count, and sample format.
- Each native frame is converted to `f32` and averaged to mono inside the
  callback. The callback pushes one mono sample per frame to an SPSC ring.
- The ring holds two seconds of mono input at the negotiated device sample
  rate. If full, the callback drops the newest whole mono frame; it never waits
  for the resampler. The drop counter is an atomic.
- The callback does not allocate, lock, or block. A malformed trailing partial
  frame and CPAL stream errors are reported to the capture manager through
  atomic flags.

## Resampler and PCM sink

- The resampler worker owns the opposite ring endpoint and keeps rubato's
  filter state for the duration of each capture session.
- Output is 16 kHz mono signed 16-bit little-endian, in complete 20 ms chunks
  (320 samples / 640 bytes). A final fragment shorter than 20 ms is discarded.
- The worker sends to a bounded `std::sync::mpsc::sync_channel` of 512 chunks
  (about 10.24 seconds). It uses non-blocking `try_send`; when full, it drops
  the newest complete chunk and increments the drop counter. No backpressure
  reaches CPAL.

## STT handoff

- The adapter's PCM pump runs off the CPAL thread and forwards chunks to the
  Tokio STT bridge queue, bounded at 3,072 messages (up to 61.44 seconds of
  20 ms chunks, with control messages sharing that capacity).
- PCM enqueue is non-blocking. A full bridge queue drops the newest complete
  chunk and increments its counter. A closed queue is logged when diagnostic
  logging is enabled. Audio is never allowed to block the callback.
- Start uses `try_send`; a full/closed bridge queue becomes a start error.
  Finish and cancel use `blocking_send` on the adapter/event thread, so they
  wait behind already-accepted messages and preserve ordering. Named-pipe
  writes have a five-second timeout; connection establishment has a five-
  second timeout.

## Control and lifecycle channels

- Audio capture-manager commands use a bounded channel of 8. They are sent by
  control threads, not the CPAL callback; callers may wait for capacity and
  receive a one-item synchronous reply.
- Capture lifecycle events use an unbounded standard channel so Started,
  Stopped, and Failed are not silently discarded due to temporary consumer
  delay. The STT worker event channel is also unbounded.
- This unbounded behavior is limited to low-rate control/lifecycle events, not
  audio payloads. PCM audio uses only the bounded queues above.

## Cancellation and discard

- Cancel sets the discard flag under a gate shared with chunk enqueue, drains
  the queued engine PCM, and sends STT Cancel. The session state machine allows
  only one active capture session at a time, so that queue contains only the
  cancelled capture's chunks. If capture sessions ever become concurrent,
  this drain must change to retain chunks belonging to other sessions. A chunk
  racing with cancellation is either enqueued before the cancellation gate
  closes or discarded; it cannot be enqueued after the cancel decision.
- Normal stop drains accepted input and resampler delay before the adapter
  forwards queued chunks and then Finish. Sessions shorter than 300 ms are
  discarded by the session adapter and do not produce an STT clip.

The audio-engine CLI's `--wav-replay` path is an offline repeatability harness;
it may allocate for the input file and does not alter these live callback
guarantees.
