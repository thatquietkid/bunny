use std::sync::mpsc::{Receiver, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audioadapter_buffers::direct::InterleavedSlice;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use rtrb::{Consumer, RingBuffer};
use rubato::{Fft, FixedSync, Resampler};

pub const INPUT_SAMPLE_RATE: usize = 48_000;
pub const TARGET_SAMPLE_RATE: usize = 16_000;
pub const CHUNK_DURATION_MS: usize = 20;
pub const PCM_SAMPLES_PER_CHUNK: usize = 320;
pub const PCM_CHUNK_BYTES: usize = 640;
const RESAMPLER_CHUNK_FRAMES: usize = 1024;
const RING_BUFFER_SECONDS: usize = 2;
const MANAGER_POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub struct PcmChunk {
    pub session_id: u64,
    /// Exactly 320 signed 16-bit, little-endian, 16 kHz mono samples.
    pub bytes: [u8; PCM_CHUNK_BYTES],
}

/// Bounded downstream PCM queue. A full queue drops the newest complete chunk.
pub struct LocalPcmSink {
    sender: SyncSender<PcmChunk>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmSendError {
    Full,
    Disconnected,
}

impl LocalPcmSink {
    pub fn new(sender: SyncSender<PcmChunk>) -> Self {
        Self { sender }
    }

    pub fn try_send(&self, chunk: PcmChunk) -> Result<(), PcmSendError> {
        match self.sender.try_send(chunk) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(PcmSendError::Full),
            Err(TrySendError::Disconnected(_)) => Err(PcmSendError::Disconnected),
        }
    }
}

pub fn pcm_sink(capacity: usize) -> (LocalPcmSink, Receiver<PcmChunk>) {
    let (sender, receiver) = sync_channel(capacity.max(1));
    (LocalPcmSink::new(sender), receiver)
}

/// Runs recorded mono samples through the production resampler and PCM chunker.
/// This offline replay entry point is for repeatable device-independent harness
/// runs; live microphone capture still uses the fixed-duration ring buffer.
pub fn process_recorded_mono(
    samples: &[f32],
    input_sample_rate: usize,
    session_id: u64,
    sink: LocalPcmSink,
) -> Result<ReplayStats, String> {
    if input_sample_rate == 0 {
        return Err("WAV sample rate must be greater than zero.".into());
    }
    let (mut producer, consumer) = RingBuffer::<f32>::new(samples.len().max(1));
    for &sample in samples {
        producer
            .push(sample)
            .map_err(|_| "Unable to buffer WAV replay samples.".to_string())?;
    }
    drop(producer);

    let processed_input_frames = Arc::new(AtomicUsize::new(0));
    let dropped_chunks = Arc::new(AtomicUsize::new(0));
    let worker_dropped_chunks = Arc::clone(&dropped_chunks);
    let result = run_worker(
        consumer,
        WorkerSignals {
            stop: Arc::new(AtomicBool::new(true)),
            discard_audio: Arc::new(AtomicBool::new(false)),
            discard_gate: Arc::new(Mutex::new(())),
            processed_input_frames: Arc::clone(&processed_input_frames),
            dropped_chunks: worker_dropped_chunks,
        },
        session_id,
        Arc::new(sink),
        input_sample_rate,
    );
    result.map(|()| ReplayStats {
        processed_input_frames: processed_input_frames.load(Ordering::Relaxed),
        dropped_pcm_chunks: dropped_chunks.load(Ordering::Relaxed),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayStats {
    pub processed_input_frames: usize,
    pub dropped_pcm_chunks: usize,
}

#[derive(Debug, Clone)]
pub enum CaptureEvent {
    Started {
        session_id: u64,
        input_device: InputDeviceInfo,
    },
    Stopped {
        session_id: u64,
        captured_for: Duration,
    },
    Failed {
        session_id: u64,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    pub device_name: String,
    pub sample_rate_hz: usize,
    pub channels: usize,
    pub sample_format: String,
}

impl InputDeviceInfo {
    pub fn summary(&self) -> String {
        format!(
            "{}: {} Hz, {} channels, {}",
            self.device_name, self.sample_rate_hz, self.channels, self.sample_format
        )
    }
}

fn default_input_device_info(
    sample_rate_hz: usize,
    channels: usize,
    sample_format: &str,
) -> InputDeviceInfo {
    InputDeviceInfo {
        // CPAL 0.15's WASAPI name lookup can panic internally while querying
        // the native property store; keep the harness diagnostic non-invasive.
        device_name: "Default WASAPI input".into(),
        sample_rate_hz,
        channels,
        sample_format: sample_format.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Stop,
    Cancel,
}

enum ManagerCommand {
    Start {
        session_id: u64,
        reply: SyncSender<Result<(), String>>,
    },
    Stop {
        session_id: u64,
        reason: StopReason,
        reply: SyncSender<Result<(), String>>,
    },
}

struct ActiveSession {
    session_id: u64,
    input_device: InputDeviceInfo,
    stop: Arc<AtomicBool>,
    discard_audio: Arc<AtomicBool>,
    discard_gate: Arc<Mutex<()>>,
    stream: Stream,
    worker: Option<JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
    callback_failed: Arc<AtomicBool>,
    malformed_input: Arc<AtomicBool>,
    started_at: Instant,
}

struct WorkerSignals {
    stop: Arc<AtomicBool>,
    discard_audio: Arc<AtomicBool>,
    discard_gate: Arc<Mutex<()>>,
    processed_input_frames: Arc<AtomicUsize>,
    dropped_chunks: Arc<AtomicUsize>,
}

/// Thread-safe handle to the capture manager. The CPAL stream itself stays on
/// the manager thread because WASAPI streams are not Send.
pub struct AudioCapture {
    commands: SyncSender<ManagerCommand>,
    dropped_input_frames: Arc<AtomicUsize>,
    dropped_pcm_chunks: Arc<AtomicUsize>,
    malformed_input_samples: Arc<AtomicUsize>,
    processed_input_frames: Arc<AtomicUsize>,
    manager_startup_error: Option<String>,
}

impl AudioCapture {
    /// `event_capacity` is kept for API compatibility. Lifecycle events use an
    /// unbounded control channel so Started/Stopped/Failed cannot be dropped
    /// when the receiver is briefly busy.
    pub fn new(sink: LocalPcmSink, _event_capacity: usize) -> (Arc<Self>, Receiver<CaptureEvent>) {
        let (commands, command_receiver) = sync_channel(8);
        let (events, event_receiver) = channel();
        let (ready_sender, ready_receiver) = sync_channel(1);
        let dropped_input_frames = Arc::new(AtomicUsize::new(0));
        let dropped_pcm_chunks = Arc::new(AtomicUsize::new(0));
        let malformed_input_samples = Arc::new(AtomicUsize::new(0));
        let processed_input_frames = Arc::new(AtomicUsize::new(0));

        let worker_dropped_input = Arc::clone(&dropped_input_frames);
        let worker_dropped_pcm = Arc::clone(&dropped_pcm_chunks);
        let worker_malformed_samples = Arc::clone(&malformed_input_samples);
        let worker_processed_input_frames = Arc::clone(&processed_input_frames);
        let manager_result = thread::Builder::new()
            .name("audio-capture-manager".into())
            .spawn(move || {
                let _ = ready_sender.send(());
                run_manager(
                    command_receiver,
                    events,
                    Arc::new(sink),
                    worker_dropped_input,
                    worker_dropped_pcm,
                    worker_malformed_samples,
                    worker_processed_input_frames,
                );
            });
        let manager_startup_error = match manager_result {
            Ok(_manager) => ready_receiver
                .recv()
                .err()
                .map(|_| "Audio capture manager failed to start.".to_string()),
            Err(error) => Some(format!("Unable to start audio capture manager: {error}")),
        };

        (
            Arc::new(Self {
                commands,
                dropped_input_frames,
                dropped_pcm_chunks,
                malformed_input_samples,
                processed_input_frames,
                manager_startup_error,
            }),
            event_receiver,
        )
    }

    /// Count of downmixed mono samples dropped because the input ring was full.
    pub fn dropped_input_samples(&self) -> usize {
        self.dropped_input_frames.load(Ordering::Relaxed)
    }

    pub fn dropped_input_frames(&self) -> usize {
        self.dropped_input_frames.load(Ordering::Relaxed)
    }

    /// Count of complete PCM chunks dropped because the downstream queue was full.
    pub fn dropped_pcm_chunks(&self) -> usize {
        self.dropped_pcm_chunks.load(Ordering::Relaxed)
    }

    pub fn malformed_input_samples(&self) -> usize {
        self.malformed_input_samples.load(Ordering::Relaxed)
    }

    /// Number of input frames consumed by the resampler in the latest session.
    pub fn processed_input_frames(&self) -> usize {
        self.processed_input_frames.load(Ordering::Relaxed)
    }

    pub fn start(&self, session_id: u64) -> Result<(), String> {
        self.send_command(|reply| ManagerCommand::Start { session_id, reply })
    }

    pub fn stop(&self, session_id: u64, reason: StopReason) -> Result<(), String> {
        self.send_command(|reply| ManagerCommand::Stop {
            session_id,
            reason,
            reply,
        })
    }

    fn send_command(
        &self,
        make_command: impl FnOnce(SyncSender<Result<(), String>>) -> ManagerCommand,
    ) -> Result<(), String> {
        if let Some(error) = &self.manager_startup_error {
            return Err(error.clone());
        }
        let (reply, response) = sync_channel(1);
        self.commands
            .send(make_command(reply))
            .map_err(|_| "Audio capture manager is unavailable.".to_string())?;
        response
            .recv()
            .map_err(|_| "Audio capture manager stopped unexpectedly.".to_string())?
    }
}

fn run_manager(
    commands: Receiver<ManagerCommand>,
    events: std::sync::mpsc::Sender<CaptureEvent>,
    sink: Arc<LocalPcmSink>,
    dropped_input_frames: Arc<AtomicUsize>,
    dropped_pcm_chunks: Arc<AtomicUsize>,
    malformed_input_samples: Arc<AtomicUsize>,
    processed_input_frames: Arc<AtomicUsize>,
) {
    let mut active: Option<ActiveSession> = None;
    loop {
        if let Some(session) = active.as_ref() {
            let failure = session.failure.lock().ok().and_then(|mut slot| slot.take());
            let callback_failed = session.callback_failed.swap(false, Ordering::AcqRel);
            let malformed = session.malformed_input.swap(false, Ordering::AcqRel);
            if failure.is_some() || callback_failed || malformed {
                let session_id = session.session_id;
                stop_active(&mut active);
                let _ = events.send(CaptureEvent::Failed {
                    session_id,
                    message: failure.unwrap_or_else(|| {
                        if malformed {
                            "Microphone returned an incomplete audio frame.".into()
                        } else {
                            "Microphone stream failed.".into()
                        }
                    }),
                });
                continue;
            }
        }

        match commands.recv_timeout(MANAGER_POLL_INTERVAL) {
            Ok(ManagerCommand::Start { session_id, reply }) => {
                let result = if active.is_some() {
                    Err("An audio session is already active.".to_string())
                } else {
                    start_session(
                        session_id,
                        &events,
                        Arc::clone(&sink),
                        Arc::clone(&dropped_input_frames),
                        Arc::clone(&dropped_pcm_chunks),
                        Arc::clone(&malformed_input_samples),
                        Arc::clone(&processed_input_frames),
                    )
                    .map(|session| {
                        let input_device = session.input_device.clone();
                        active = Some(session);
                        let _ = events.send(CaptureEvent::Started {
                            session_id,
                            input_device,
                        });
                    })
                };
                let _ = reply.send(result);
            }
            Ok(ManagerCommand::Stop {
                session_id,
                reason,
                reply,
            }) => {
                let result = match active.as_ref() {
                    None => Err("No audio session is active.".to_string()),
                    Some(session) if session.session_id != session_id => {
                        Err("Session ID does not match the active audio session.".to_string())
                    }
                    Some(_) => {
                        let session = active.take().expect("active session was checked");
                        let captured_for = session.started_at.elapsed();
                        let stop_result = finish_session(session, reason == StopReason::Stop);
                        match stop_result {
                            Ok(()) if reason == StopReason::Stop => {
                                let _ = events.send(CaptureEvent::Stopped {
                                    session_id,
                                    captured_for,
                                });
                                Ok(())
                            }
                            Ok(()) => Ok(()),
                            Err(message) => {
                                let _ = events.send(CaptureEvent::Failed {
                                    session_id,
                                    message: message.clone(),
                                });
                                Err(message)
                            }
                        }
                    }
                };
                let _ = reply.send(result);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                stop_active(&mut active);
                break;
            }
        }
    }
}

fn start_session(
    session_id: u64,
    events: &std::sync::mpsc::Sender<CaptureEvent>,
    sink: Arc<LocalPcmSink>,
    dropped_input_frames: Arc<AtomicUsize>,
    dropped_pcm_chunks: Arc<AtomicUsize>,
    malformed_input_samples: Arc<AtomicUsize>,
    processed_input_frames: Arc<AtomicUsize>,
) -> Result<ActiveSession, String> {
    processed_input_frames.store(0, Ordering::Relaxed);
    let (device, config, sample_format, channels, input_sample_rate) = default_input_config()?;
    let input_device =
        default_input_device_info(input_sample_rate, channels, &format!("{sample_format:?}"));
    let (producer, consumer) = RingBuffer::<f32>::new(input_sample_rate * RING_BUFFER_SECONDS);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let discard_audio = Arc::new(AtomicBool::new(false));
    let worker_discard_audio = Arc::clone(&discard_audio);
    let discard_gate = Arc::new(Mutex::new(()));
    let worker_discard_gate = Arc::clone(&discard_gate);
    let worker_failure = Arc::new(Mutex::new(None));
    let worker_failure_slot = Arc::clone(&worker_failure);
    let callback_failed = Arc::new(AtomicBool::new(false));
    let first_input_frame_received = Arc::new(AtomicBool::new(false));
    let malformed_input = Arc::new(AtomicBool::new(false));
    let worker_dropped_chunks = Arc::clone(&dropped_pcm_chunks);

    let worker = thread::Builder::new()
        .name(format!("audio-resampler-{session_id}"))
        .spawn(move || {
            if let Err(message) = run_worker(
                consumer,
                WorkerSignals {
                    stop: Arc::clone(&worker_stop),
                    discard_audio: worker_discard_audio,
                    discard_gate: worker_discard_gate,
                    processed_input_frames,
                    dropped_chunks: worker_dropped_chunks,
                },
                session_id,
                sink,
                input_sample_rate,
            ) {
                if let Ok(mut slot) = worker_failure_slot.lock() {
                    *slot = Some(message);
                }
                worker_stop.store(true, Ordering::Release);
            }
        })
        .map_err(|e| format!("Unable to start audio worker: {e}"))?;

    let stream = match build_input_stream(
        &device,
        &config,
        sample_format,
        channels,
        producer,
        InputCallbackState {
            first_frame_received: Arc::clone(&first_input_frame_received),
            malformed_input: Arc::clone(&malformed_input),
            malformed_samples: Arc::clone(&malformed_input_samples),
            callback_failed: Arc::clone(&callback_failed),
            dropped_frames: Arc::clone(&dropped_input_frames),
        },
    ) {
        Ok(stream) => stream,
        Err(error) => {
            stop.store(true, Ordering::Release);
            let _ = worker.join();
            return Err(format!("Unable to open microphone stream: {error}"));
        }
    };

    if let Err(error) = stream.play() {
        stop.store(true, Ordering::Release);
        drop(stream);
        let _ = worker.join();
        return Err(format!("Unable to start microphone stream: {error}"));
    }

    // WASAPI shared-mode devices can take a short time to deliver their first
    // packet after play(). Do not report the session as started until the
    // callback has supplied input, so callers can treat Started as readiness.
    let first_frame_deadline = Instant::now() + Duration::from_secs(2);
    while !first_input_frame_received.load(Ordering::Acquire)
        && Instant::now() < first_frame_deadline
    {
        thread::sleep(Duration::from_millis(1));
    }
    if !first_input_frame_received.load(Ordering::Acquire) {
        drop(stream);
        stop.store(true, Ordering::Release);
        let _ = worker.join();
        return Err(
            "Microphone stream started but supplied no input frames within 2 seconds.".into(),
        );
    }

    let _ = events;
    Ok(ActiveSession {
        session_id,
        input_device,
        stop,
        discard_audio,
        discard_gate,
        stream,
        worker: Some(worker),
        failure: worker_failure,
        callback_failed,
        malformed_input,
        started_at: Instant::now(),
    })
}

fn default_input_config() -> Result<(Device, StreamConfig, SampleFormat, usize, usize), String> {
    #[cfg(target_os = "windows")]
    let host = cpal::host_from_id(cpal::HostId::Wasapi)
        .map_err(|e| format!("WASAPI is unavailable: {e}"))?;
    #[cfg(not(target_os = "windows"))]
    let host = cpal::default_host();

    let device = host
        .default_input_device()
        .ok_or_else(|| "No default microphone found.".to_string())?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Unable to get the default microphone configuration: {e}"))?;
    let channels = usize::from(supported.channels());
    let sample_rate = supported.sample_rate().0 as usize;
    if channels == 0 || sample_rate == 0 {
        return Err("The default microphone returned an invalid audio configuration.".into());
    }
    let sample_format = supported.sample_format();
    Ok((
        device,
        supported.into(),
        sample_format,
        channels,
        sample_rate,
    ))
}

#[derive(Clone)]
struct InputCallbackState {
    first_frame_received: Arc<AtomicBool>,
    malformed_input: Arc<AtomicBool>,
    malformed_samples: Arc<AtomicUsize>,
    callback_failed: Arc<AtomicBool>,
    dropped_frames: Arc<AtomicUsize>,
}

fn build_input_stream(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    channels: usize,
    producer: rtrb::Producer<f32>,
    callback_state: InputCallbackState,
) -> Result<Stream, String> {
    macro_rules! build {
        ($sample_type:ty) => {
            build_typed_input_stream::<$sample_type>(
                device,
                config,
                channels,
                producer,
                callback_state.clone(),
            )
        };
    }

    let result = match sample_format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        format => return Err(format!("Unsupported microphone sample format: {format:?}.")),
    };
    result.map_err(|error| error.to_string())
}

fn build_typed_input_stream<T>(
    device: &Device,
    config: &StreamConfig,
    channels: usize,
    mut producer: rtrb::Producer<f32>,
    callback_state: InputCallbackState,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let stream_error_state = callback_state.clone();
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            // Average all channels to mono. Conversion and queue writes stay
            // allocation-free and non-blocking on the native audio callback.
            for frame in data.chunks_exact(channels) {
                callback_state
                    .first_frame_received
                    .store(true, Ordering::Release);
                if producer.push(downmix_frame(frame)).is_err() {
                    callback_state
                        .dropped_frames
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
            let trailing_samples = data.len() % channels;
            if trailing_samples != 0 {
                callback_state
                    .malformed_input
                    .store(true, Ordering::Release);
                callback_state
                    .malformed_samples
                    .fetch_add(trailing_samples, Ordering::Relaxed);
            }
        },
        move |_error| {
            stream_error_state
                .callback_failed
                .store(true, Ordering::Release);
        },
        None,
    )
}

fn downmix_frame<T>(frame: &[T]) -> f32
where
    T: Sample,
    f32: FromSample<T>,
{
    frame
        .iter()
        .map(|sample| sample.to_sample::<f32>())
        .sum::<f32>()
        / frame.len() as f32
}

fn stop_active(active: &mut Option<ActiveSession>) {
    if let Some(session) = active.take() {
        let _ = finish_session(session, false);
    }
}

fn finish_session(mut session: ActiveSession, flush_audio: bool) -> Result<(), String> {
    if !flush_audio {
        {
            let _gate = session
                .discard_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            session.discard_audio.store(true, Ordering::Release);
        }
    }
    drop(session.stream);
    session.stop.store(true, Ordering::Release);
    if let Some(worker) = session.worker.take() {
        worker
            .join()
            .map_err(|_| "Audio worker panicked during shutdown.")?;
    }
    if session.callback_failed.load(Ordering::Acquire) {
        return Err("Microphone stream failed.".into());
    }
    if session.malformed_input.load(Ordering::Acquire) {
        return Err("Microphone returned an incomplete audio frame.".into());
    }
    if let Some(message) = session.failure.lock().ok().and_then(|mut slot| slot.take()) {
        return Err(message);
    }
    Ok(())
}

fn run_worker(
    mut consumer: Consumer<f32>,
    signals: WorkerSignals,
    session_id: u64,
    sink: Arc<LocalPcmSink>,
    input_sample_rate: usize,
) -> Result<(), String> {
    let mut resampler = Fft::<f32>::new(
        input_sample_rate,
        TARGET_SAMPLE_RATE,
        RESAMPLER_CHUNK_FRAMES,
        1,
        FixedSync::Input,
    )
    .map_err(|e| format!("Resampler initialization failed: {e}"))?;

    let input_frames = resampler.input_frames_next();
    let output_capacity = resampler.output_frames_max();
    let mut mono_input = vec![0.0_f32; input_frames];
    let mut output = vec![0.0_f32; output_capacity];
    let mut pcm = [0_i16; PCM_SAMPLES_PER_CHUNK];
    let mut pcm_len = 0;
    let mut startup_delay = resampler.output_delay();
    let mut captured_input_frames = 0_usize;
    let mut emitted_output_frames = 0_usize;
    let mut target_output_frames = None;

    loop {
        if signals.discard_audio.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut filled_frames = 0;
        while filled_frames < input_frames {
            match consumer.pop() {
                Ok(sample) => {
                    mono_input[filled_frames] = sample;
                    filled_frames += 1;
                    captured_input_frames += 1;
                }
                Err(_) if signals.stop.load(Ordering::Acquire) => {
                    target_output_frames.get_or_insert(
                        captured_input_frames * TARGET_SAMPLE_RATE / input_sample_rate,
                    );
                    break;
                }
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }

        if filled_frames == 0 && target_output_frames == Some(0) {
            return Ok(());
        }
        if filled_frames < input_frames {
            mono_input[filled_frames..].fill(0.0);
        }
        signals
            .processed_input_frames
            .store(captured_input_frames, Ordering::Relaxed);

        let input_adapter = InterleavedSlice::new(&mono_input, 1, input_frames)
            .map_err(|e| format!("Resampler input adapter failed: {e}"))?;
        let mut output_adapter = InterleavedSlice::new_mut(&mut output, 1, output_capacity)
            .map_err(|e| format!("Resampler output adapter failed: {e}"))?;
        let (_, frames_written) = resampler
            .process_into_buffer(&input_adapter, &mut output_adapter, None)
            .map_err(|e| format!("Resampling failed: {e}"))?;

        for &sample in &output[..frames_written] {
            if signals.discard_audio.load(Ordering::Acquire) {
                return Ok(());
            }
            if startup_delay > 0 {
                startup_delay -= 1;
                continue;
            }
            if target_output_frames.is_some_and(|target| emitted_output_frames >= target) {
                break;
            }
            emitted_output_frames += 1;
            let sample = sample.clamp(-1.0, 1.0);
            pcm[pcm_len] = if sample <= -1.0 {
                i16::MIN
            } else {
                (sample * i16::MAX as f32).round() as i16
            };
            pcm_len += 1;

            if pcm_len == PCM_SAMPLES_PER_CHUNK {
                let mut bytes = [0_u8; PCM_CHUNK_BYTES];
                for (index, sample) in pcm.iter().enumerate() {
                    let encoded = sample.to_le_bytes();
                    bytes[index * 2] = encoded[0];
                    bytes[index * 2 + 1] = encoded[1];
                }
                let chunk = PcmChunk { session_id, bytes };
                match try_send_pcm_chunk(
                    &sink,
                    chunk,
                    &signals.discard_gate,
                    &signals.discard_audio,
                ) {
                    PcmSendResult::Delivered => {}
                    PcmSendResult::QueueFull => {
                        signals.dropped_chunks.fetch_add(1, Ordering::Relaxed);
                    }
                    PcmSendResult::SinkDisconnected => {
                        return Err("PCM receiver disconnected.".into());
                    }
                    PcmSendResult::Cancelled => return Ok(()),
                }
                pcm_len = 0;
            }
        }

        if target_output_frames.is_some_and(|target| emitted_output_frames >= target) {
            // Stop only after queued input and the resampler delay have been
            // drained. Any final fragment shorter than 20 ms is discarded.
            return Ok(());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PcmSendResult {
    Delivered,
    QueueFull,
    SinkDisconnected,
    Cancelled,
}

fn try_send_pcm_chunk(
    sink: &LocalPcmSink,
    chunk: PcmChunk,
    discard_gate: &Mutex<()>,
    discard_audio: &AtomicBool,
) -> PcmSendResult {
    let _gate = discard_gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if discard_audio.load(Ordering::Acquire) {
        return PcmSendResult::Cancelled;
    }
    match sink.try_send(chunk) {
        Ok(()) => PcmSendResult::Delivered,
        Err(PcmSendError::Full) => PcmSendResult::QueueFull,
        Err(PcmSendError::Disconnected) => PcmSendResult::SinkDisconnected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn capture_start_summary_reports_the_negotiated_device_format() {
        let info = InputDeviceInfo {
            device_name: "USB Mic".into(),
            sample_rate_hz: 44_100,
            channels: 2,
            sample_format: "F32".into(),
        };
        assert_eq!(info.summary(), "USB Mic: 44100 Hz, 2 channels, F32");
    }

    #[test]
    fn default_input_summary_does_not_require_unsafe_device_name_lookup() {
        let info = default_input_device_info(44_100, 2, "F32");

        assert_eq!(
            info.summary(),
            "Default WASAPI input: 44100 Hz, 2 channels, F32"
        );
    }

    #[test]
    fn downmixes_device_channels_into_mono_frames() {
        assert_eq!(downmix_frame(&[0.5_f32]), 0.5);
        assert_eq!(downmix_frame(&[0.25_f32, -0.25_f32]), 0.0);
        assert_eq!(downmix_frame(&[0.0_f32, 0.5_f32, 1.0_f32]), 0.5);
    }

    fn worker_signals(stop: bool, discard_audio: bool) -> WorkerSignals {
        WorkerSignals {
            stop: Arc::new(AtomicBool::new(stop)),
            discard_audio: Arc::new(AtomicBool::new(discard_audio)),
            discard_gate: Arc::new(Mutex::new(())),
            processed_input_frames: Arc::new(AtomicUsize::new(0)),
            dropped_chunks: Arc::new(AtomicUsize::new(0)),
        }
    }

    #[test]
    fn resampler_converts_native_44_1khz_input_to_20ms_mono_pcm_chunks() {
        let source_sample_rate = 44_100;
        let (mut producer, consumer) = RingBuffer::<f32>::new(source_sample_rate);
        for frame in 0..source_sample_rate {
            let sample = (TAU * 440.0 * frame as f32 / source_sample_rate as f32).sin() * 0.5;
            producer.push(sample).unwrap();
        }
        drop(producer);

        let (sink, receiver) = pcm_sink(64);
        run_worker(
            consumer,
            worker_signals(true, false),
            17,
            Arc::new(sink),
            source_sample_rate,
        )
        .unwrap();

        let chunks: Vec<_> = receiver.try_iter().collect();
        assert_eq!(chunks.len(), TARGET_SAMPLE_RATE / PCM_SAMPLES_PER_CHUNK);
        assert!(chunks.iter().all(|chunk| chunk.session_id == 17));
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.bytes.len() == PCM_CHUNK_BYTES)
        );
        assert!(chunks.iter().any(|chunk| {
            chunk
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .any(|sample| i16::from_le_bytes(*sample) != 0)
        }));
    }

    #[test]
    fn cancelled_resampler_discards_queued_audio_without_emitting_pcm() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(2048);
        for frame in 0..2048 {
            let sample = (TAU * frame as f32 / 32.0).sin();
            producer.push(sample).unwrap();
        }
        drop(producer);

        let (sink, receiver) = pcm_sink(8);
        run_worker(
            consumer,
            worker_signals(true, true),
            18,
            Arc::new(sink),
            INPUT_SAMPLE_RATE,
        )
        .unwrap();

        assert_eq!(receiver.try_iter().count(), 0);
    }

    #[test]
    fn cancellation_gate_prevents_a_pending_pcm_send() {
        let (sink, receiver) = pcm_sink(1);
        let sink = Arc::new(sink);
        let discard_audio = Arc::new(AtomicBool::new(false));
        let discard_gate = Arc::new(Mutex::new(()));
        let gate_guard = discard_gate.lock().unwrap();
        let (ready_sender, ready_receiver) = sync_channel(1);
        let worker_sink = Arc::clone(&sink);
        let worker_discard = Arc::clone(&discard_audio);
        let worker_gate = Arc::clone(&discard_gate);
        let worker = thread::spawn(move || {
            ready_sender.send(()).unwrap();
            try_send_pcm_chunk(
                &worker_sink,
                PcmChunk {
                    session_id: 19,
                    bytes: [0; PCM_CHUNK_BYTES],
                },
                &worker_gate,
                &worker_discard,
            )
        });

        ready_receiver.recv().unwrap();
        discard_audio.store(true, Ordering::Release);
        drop(gate_guard);

        assert_eq!(worker.join().unwrap(), PcmSendResult::Cancelled);
        assert_eq!(receiver.try_iter().count(), 0);
    }

    #[test]
    fn bounded_pcm_sink_drops_the_newest_complete_chunk_when_full() {
        let (sink, receiver) = pcm_sink(1);
        let retained = PcmChunk {
            session_id: 1,
            bytes: [1; PCM_CHUNK_BYTES],
        };
        let dropped = PcmChunk {
            session_id: 2,
            bytes: [2; PCM_CHUNK_BYTES],
        };

        sink.try_send(retained).unwrap();
        assert_eq!(sink.try_send(dropped), Err(PcmSendError::Full));
        assert_eq!(receiver.recv().unwrap().session_id, 1);
        drop(receiver);
        assert!(matches!(
            sink.try_send(PcmChunk {
                session_id: 3,
                bytes: [3; PCM_CHUNK_BYTES],
            }),
            Err(PcmSendError::Disconnected)
        ));
    }

    #[test]
    fn disconnected_pcm_sink_fails_the_worker_instead_of_counting_a_drop() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(INPUT_SAMPLE_RATE);
        for frame in 0..INPUT_SAMPLE_RATE {
            let sample = (TAU * 440.0 * frame as f32 / INPUT_SAMPLE_RATE as f32).sin() * 0.5;
            producer.push(sample).unwrap();
        }
        drop(producer);

        let (sink, receiver) = pcm_sink(1);
        drop(receiver);
        let signals = worker_signals(true, false);
        let dropped_chunks = Arc::clone(&signals.dropped_chunks);
        let result = run_worker(consumer, signals, 20, Arc::new(sink), INPUT_SAMPLE_RATE);

        assert_eq!(result.unwrap_err(), "PCM receiver disconnected.");
        assert_eq!(dropped_chunks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn bounded_input_ring_drops_newest_mono_frame_when_full() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(1);
        producer.push(0.25).unwrap();
        assert!(producer.push(0.5).is_err());
        assert_eq!(consumer.pop().unwrap(), 0.25);
    }
}
