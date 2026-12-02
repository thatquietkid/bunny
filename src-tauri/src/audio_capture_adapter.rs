use std::env;
use std::sync::{Arc, Mutex, mpsc::Receiver};
use std::thread;

use crate::{
    capture_contract::{CaptureControl, CaptureEvent, CapturePort},
    session::RECORDING_MINIMUM_DURATION,
    session_controller::SessionController,
    stt_bridge::SttBridge,
};
use audio_engine::{AudioCapture, CaptureEvent as EngineEvent, PcmChunk, StopReason, pcm_sink};
use tauri::{AppHandle, Emitter};

pub struct AudioCaptureAdapter {
    engine: Arc<AudioCapture>,
    stt: SttBridge,
    pcm_receiver: Arc<Mutex<Receiver<PcmChunk>>>,
}

impl AudioCaptureAdapter {
    pub fn new(app: AppHandle, controller: &SessionController) -> Result<Arc<Self>, String> {
        // At 50 chunks/second, this gives the PCM pump up to 10 seconds of
        // scheduling headroom without adding work to the CPAL callback.
        let (sink, pcm_receiver) = pcm_sink(512);
        let pcm_receiver = Arc::new(Mutex::new(pcm_receiver));
        let app_for_stt = app.clone();
        let stt = SttBridge::new(app_for_stt)?;
        let (engine, events) = AudioCapture::new(sink, 32);
        let adapter = Arc::new(Self {
            engine,
            stt: stt.clone(),
            pcm_receiver: pcm_receiver.clone(),
        });

        // Drain the bounded audio-engine queue off the CPAL callback. A full
        // STT queue drops its newest complete 20 ms chunk.
        {
            let receiver = pcm_receiver.clone();
            let app_handle = app.clone();
            thread::Builder::new()
                .name("pcm-to-stt".into())
                .spawn(move || pcm_pump(receiver, stt, app_handle))
                .map_err(|error| format!("Unable to start PCM pump: {error}"))?;
        }

        // Avoid an Arc cycle between controller and capture adapter.
        let weak_controller = controller.weak_inner();
        let event_receiver = pcm_receiver;
        let event_stt = adapter.stt.clone();
        let event_engine = Arc::clone(&adapter.engine);
        thread::Builder::new()
            .name("audio-capture-events".into())
            .spawn(move || {
                let mut last_dropped_frames = 0;
                let mut last_dropped_chunks = 0;
                while let Ok(event) = events.recv() {
                    let session_id = match &event {
                        EngineEvent::Started { session_id, .. }
                        | EngineEvent::Stopped { session_id, .. }
                        | EngineEvent::Failed { session_id, .. } => *session_id,
                    };

                    if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                        eprintln!("Audio engine event received for session {session_id}: {}.", match &event {
                            EngineEvent::Started { .. } => "started",
                            EngineEvent::Stopped { .. } => "stopped",
                            EngineEvent::Failed { .. } => "failed",
                        });
                    }

                    if matches!(&event, EngineEvent::Started { .. }) {
                        last_dropped_frames = event_engine.dropped_input_frames();
                        last_dropped_chunks = event_engine.dropped_pcm_chunks();
                    }

                        let Some(controller) = SessionController::from_weak_inner(&weak_controller)
                        else {
                            break;
                        };

                        // Publish capture completion before forwarding audio or
                        // finishing STT. The STT queue must never hold the
                        // session UI in its stopping state.
                        let capture_event = match &event {
                            EngineEvent::Started { .. } => Some(CaptureEvent::Started {
                                session_id: crate::session::SessionId(session_id),
                            }),
                            EngineEvent::Stopped { captured_for, .. } => {
                                Some(CaptureEvent::Stopped {
                                    session_id: crate::session::SessionId(session_id),
                                    captured_for: *captured_for,
                                })
                            }
                            EngineEvent::Failed { message, .. } => {
                                Some(CaptureEvent::Failed {
                                    session_id: crate::session::SessionId(session_id),
                                    message: message.clone(),
                                })
                            }
                        };
                        if let Some(capture_event) = capture_event {
                            controller.handle_capture_event(capture_event);
                        }

                    match &event {
                        EngineEvent::Stopped { captured_for, .. }
                            if *captured_for < RECORDING_MINIMUM_DURATION =>
                        {
                            // Keep the state machine's too-short notice, but do
                            // not send a clip that it has classified as discarded.
                            if let Ok(receiver) = event_receiver.lock() {
                                discard_queued_audio(&receiver);
                            }
                            if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                                eprintln!(
                                    "Discarding short audio session {session_id} ({:.0} ms); STT will not receive it.",
                                    captured_for.as_secs_f64() * 1000.0
                                );
                            }
                            if let Err(error) = event_stt.cancel(session_id) {
                                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                                    eprintln!("STT cancel failed for short session {session_id}: {error}");
                                }
                            }
                        }
                        EngineEvent::Stopped { captured_for, .. } => {
                            // Hold the receiver lock while flushing. This
                            // orders every accepted PCM chunk before Finish.
                            if let Ok(receiver) = event_receiver.lock() {
                                forward_queued_session(&receiver, &event_stt, session_id);
                            }
                            if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                                let dropped_frames = event_engine.dropped_input_frames().saturating_sub(last_dropped_frames);
                                let dropped_chunks = event_engine.dropped_pcm_chunks().saturating_sub(last_dropped_chunks);
                                let processed_frames = event_engine.processed_input_frames();
                                eprintln!(
                                    "Audio session {session_id}: {:.2}s captured, {processed_frames} input frames processed, {dropped_frames} input frames and {dropped_chunks} PCM chunks dropped.",
                                    captured_for.as_secs_f64()
                                );
                            }
                            match event_stt.finish(session_id) {
                                Ok(()) if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() => {
                                    eprintln!("STT finish queued for session {session_id}.");
                                }
                                Err(error) if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() => {
                                    eprintln!("STT finish could not be queued for session {session_id}: {error}");
                                }
                                _ => {}
                            }
                        }
                        EngineEvent::Failed { .. } => {
                            if let Ok(receiver) = event_receiver.lock() {
                                discard_queued_audio(&receiver);
                            }
                            if let Err(error) = event_stt.cancel(session_id) {
                                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                                    eprintln!("STT cancel failed for session {session_id}: {error}");
                                }
                            }
                        }
                        EngineEvent::Started { .. } => {}
                    }
                }
            })
            .map_err(|error| format!("Unable to start capture event worker: {error}"))?;

        Ok(adapter)
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioLevelPayload {
    session_id: u64,
    level: u8,
}

fn pcm_pump(receiver: Arc<Mutex<Receiver<PcmChunk>>>, stt: SttBridge, app: AppHandle) {
    loop {
        match receiver.lock() {
            Ok(receiver) => match receiver.try_recv() {
                Ok(chunk) => {
                    // Compute RMS level for visualization (0-255)
                    let level = compute_rms_level(&chunk.bytes);
                    let _ = app.emit(
                        "island://audio-level",
                        AudioLevelPayload {
                            session_id: chunk.session_id,
                            level,
                        },
                    );
                    stt.pcm(chunk.session_id, chunk.bytes);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    drop(receiver);
                    thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            },
            Err(_) => return,
        }
    }
}

fn compute_rms_level(bytes: &[u8; stt_protocol::PCM_BYTES_PER_CHUNK]) -> u8 {
    // bytes contains 320 i16 samples (little-endian)
    let mut sum_sq: f64 = 0.0;
    for chunk in bytes.chunks_exact(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64;
        sum_sq += sample * sample;
    }
    let rms = (sum_sq / (bytes.len() / 2) as f64).sqrt();

    // Loudness is logarithmic. Linear RMS made normal speech a faint 2-8 on a
    // 0-255 scale, so the wave barely moved. Map dBFS instead, with -55 dB as
    // silence and 0 dB as full scale. Normal speech sits around -35 to -18 dB,
    // which now lands in the middle of the range where it is visible.
    let dbfs = 20.0 * (rms / 32768.0).max(1e-6).log10();
    let normalized = ((dbfs + 55.0) / 55.0).clamp(0.0, 1.0);
    (normalized * 255.0) as u8
}

fn forward_queued_session(receiver: &Receiver<PcmChunk>, stt: &SttBridge, session_id: u64) {
    while let Ok(chunk) = receiver.try_recv() {
        if chunk.session_id == session_id {
            stt.pcm(session_id, chunk.bytes);
        }
    }
}

fn discard_queued_audio(receiver: &Receiver<PcmChunk>) {
    // The lifecycle permits only one active capture session at a time, so the
    // bounded capture queue can contain only the session being cancelled.
    while receiver.try_recv().is_ok() {}
}

impl CapturePort for AudioCaptureAdapter {
    fn send(&self, control: CaptureControl) -> Result<(), String> {
        match control {
            CaptureControl::Start { session_id } => {
                self.stt.start(session_id.0)?;
                if let Err(error) = self.engine.start(session_id.0) {
                    let _ = self.stt.cancel(session_id.0);
                    return Err(error);
                }
                Ok(())
            }
            CaptureControl::Stop { session_id } => {
                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                    eprintln!(
                        "Audio adapter stopping capture for session {}.",
                        session_id.0
                    );
                }
                let result = self.engine.stop(session_id.0, StopReason::Stop);
                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                    eprintln!(
                        "Audio adapter stop returned for session {}: {}.",
                        session_id.0,
                        if result.is_ok() { "ok" } else { "error" }
                    );
                }
                result
            }
            CaptureControl::Cancel { session_id } => {
                self.engine.stop(session_id.0, StopReason::Cancel)?;
                if let Ok(receiver) = self.pcm_receiver.lock() {
                    discard_queued_audio(&receiver);
                }
                self.stt.cancel(session_id.0)
            }
        }
    }
}
