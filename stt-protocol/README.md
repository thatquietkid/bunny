# STT local pipe protocol v1

The protocol is a length-prefixed binary RPC for the local STT process. Each
packet begins with an unsigned 32-bit little-endian byte length, followed by a
single message payload. Session IDs are unsigned 64-bit little-endian values.
All transcript/error text is UTF-8.

PCM is exactly 640 raw bytes per message: 320 signed 16-bit little-endian mono
samples at 16 kHz, corresponding to one 20 ms chunk. There is no JSON, base64,
WAV header, or additional audio conversion on the pipe.

The connection starts with `Hello(version=1, sample_rate=16000, channels=1,
samples_per_chunk=320)`. The worker replies `Ready(version=1)` only after the
recognizer is loaded and the format matches. Each utterance is `Start`, zero or
more `Pcm`, then either `Finish` or `Cancel`. The worker returns `Started`, any
changed `Partial` text, then exactly one `Final` on Finish. Cancel discards the
recognition stream and emits no Final. Errors carry an optional session ID.

| Direction | Tag | Fields |
| --- | ---: | --- |
| Client | `0x01` | version `u16`, sample rate `u32`, channels `u8`, samples/chunk `u16` |
| Client | `0x02` | Start + session ID |
| Client | `0x03` | PCM + session ID + 640 bytes |
| Client | `0x04` | Finish + session ID |
| Client | `0x05` | Cancel + session ID |
| Client | `0x06` | Ping |
| Client | `0x07` | Shutdown |
| Worker | `0x81` | Ready + version `u16` |
| Worker | `0x82` | Started + session ID |
| Worker | `0x83` | Partial + session ID + UTF-8 text |
| Worker | `0x84` | Final + session ID + UTF-8 text |
| Worker | `0x85` | Failed + optional session ID + UTF-8 message |
| Worker | `0x86` | Pong |

The worker rejects unsupported protocol/PCM formats and packets larger than
the protocol limit. This crate is the shared implementation used by the worker
and the future Tauri-side client; the capture lifecycle event contract remains
separate.
