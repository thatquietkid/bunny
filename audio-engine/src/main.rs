use std::error::Error;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use audio_engine::{
    AudioCapture, CaptureEvent, LocalPcmSink, StopReason, pcm_sink, process_recorded_mono,
};

enum RunMode {
    Live { duration_ms: Option<u64> },
    Replay { wav_path: PathBuf },
}

struct Options {
    mode: RunMode,
    wav_debug_path: Option<PathBuf>,
}

struct PcmCollector {
    sink: LocalPcmSink,
    received_chunks: Arc<AtomicUsize>,
    consumer: JoinHandle<Vec<u8>>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = parse_args()?;
    match options.mode {
        RunMode::Live { duration_ms } => run_live_capture(duration_ms, options.wav_debug_path),
        RunMode::Replay { wav_path } => run_wav_replay(&wav_path, options.wav_debug_path),
    }
}

fn run_live_capture(
    duration_ms: Option<u64>,
    wav_debug_path: Option<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    let PcmCollector {
        sink,
        received_chunks,
        consumer,
    } = start_pcm_collector(wav_debug_path.is_some())?;
    let (capture, events) = AudioCapture::new(sink, 16);
    capture.start(1)?;
    println!("Capture running on the default WASAPI microphone using its native input format.");
    if let Some(duration_ms) = duration_ms {
        println!("Stopping automatically after {duration_ms} ms.");
        thread::sleep(Duration::from_millis(duration_ms));
    } else {
        println!("Press ENTER to stop.");
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
    }
    capture.stop(1, StopReason::Stop)?;

    for event in events.try_iter() {
        match event {
            CaptureEvent::Started {
                session_id,
                input_device,
            } => println!(
                "Session {session_id} started on {}.",
                input_device.summary()
            ),
            CaptureEvent::Stopped {
                session_id,
                captured_for,
            } => println!("Session {session_id} stopped after {captured_for:?}."),
            CaptureEvent::Failed {
                session_id,
                message,
            } => eprintln!("Session {session_id} failed: {message}"),
        }
    }

    let dropped_frames = capture.dropped_input_frames();
    let dropped_chunks = capture.dropped_pcm_chunks();
    let processed_input_frames = capture.processed_input_frames();
    drop(capture);
    let pcm = consumer.join().map_err(|_| "PCM sink worker panicked")?;
    report_capture(
        processed_input_frames,
        received_chunks,
        dropped_frames,
        dropped_chunks,
    );
    save_debug_wav(wav_debug_path, &pcm)?;
    Ok(())
}

fn run_wav_replay(
    wav_path: &PathBuf,
    wav_debug_path: Option<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    let (sample_rate, samples) = read_wav_mono(wav_path)?;
    println!(
        "Replaying {} mono input frames at {sample_rate} Hz through the production resampler.",
        samples.len()
    );
    let PcmCollector {
        sink,
        received_chunks,
        consumer,
    } = start_pcm_collector(wav_debug_path.is_some())?;
    let stats = process_recorded_mono(&samples, sample_rate, 1, sink)?;
    let pcm = consumer.join().map_err(|_| "PCM sink worker panicked")?;
    report_capture(
        stats.processed_input_frames,
        received_chunks,
        0,
        stats.dropped_pcm_chunks,
    );
    save_debug_wav(wav_debug_path, &pcm)?;
    Ok(())
}

fn start_pcm_collector(collect_for_wav: bool) -> Result<PcmCollector, Box<dyn Error>> {
    let (sink, pcm_receiver) = pcm_sink(512);
    let received_chunks = Arc::new(AtomicUsize::new(0));
    let consumer_chunks = Arc::clone(&received_chunks);
    let consumer = thread::Builder::new()
        .name("audio-engine-debug-sink".into())
        .spawn(move || {
            let mut pcm = Vec::new();
            while let Ok(chunk) = pcm_receiver.recv() {
                if collect_for_wav {
                    pcm.extend_from_slice(&chunk.bytes);
                }
                consumer_chunks.fetch_add(1, Ordering::Relaxed);
            }
            pcm
        })?;
    Ok(PcmCollector {
        sink,
        received_chunks,
        consumer,
    })
}

fn report_capture(
    processed_input_frames: usize,
    received_chunks: Arc<AtomicUsize>,
    dropped_frames: usize,
    dropped_chunks: usize,
) {
    println!(
        "Processed {processed_input_frames} input frames and delivered {} complete 20 ms PCM chunks; dropped {dropped_frames} input frames and {dropped_chunks} PCM chunks.",
        received_chunks.load(Ordering::Relaxed),
    );
}

fn save_debug_wav(path: Option<PathBuf>, pcm: &[u8]) -> Result<(), Box<dyn Error>> {
    if let Some(path) = path {
        write_pcm_wav(&path, pcm)?;
        println!("WAV debug dump saved to {}.", path.display());
    }
    Ok(())
}

fn parse_args() -> Result<Options, Box<dyn Error>> {
    let mut duration_ms = None;
    let mut replay_path = None;
    let mut wav_debug_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--wav-debug" => {
                if wav_debug_path.is_some() {
                    return Err("--wav-debug may only be supplied once".into());
                }
                wav_debug_path = Some(PathBuf::from(
                    args.next().ok_or("--wav-debug requires an output path")?,
                ));
            }
            "--wav-replay" => {
                if replay_path.is_some() {
                    return Err("--wav-replay may only be supplied once".into());
                }
                replay_path = Some(PathBuf::from(
                    args.next().ok_or("--wav-replay requires an input path")?,
                ));
            }
            value if value.starts_with('-') => {
                return Err(format!("Unknown option: {argument}").into());
            }
            value if duration_ms.is_none() => duration_ms = Some(value.parse::<u64>()?),
            _ => return Err(format!("Unexpected argument: {argument}").into()),
        }
    }

    let mode = match (replay_path, duration_ms) {
        (Some(_), Some(_)) => return Err("A duration cannot be used with --wav-replay".into()),
        (Some(wav_path), None) => RunMode::Replay { wav_path },
        (None, duration_ms) => RunMode::Live { duration_ms },
    };
    Ok(Options {
        mode,
        wav_debug_path,
    })
}

fn read_wav_mono(path: &PathBuf) -> Result<(usize, Vec<f32>), Box<dyn Error>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    let sample_rate = spec.sample_rate as usize;
    if channels == 0 || sample_rate == 0 {
        return Err("WAV must have a positive channel count and sample rate".into());
    }
    if spec.sample_format == hound::SampleFormat::Int && !(8..=32).contains(&spec.bits_per_sample) {
        return Err("Integer WAV replay supports bit depths from 8 through 32 bits".into());
    }

    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 / scale))
                .collect::<Result<_, _>>()?
        }
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
    };
    let frames = interleaved.chunks_exact(channels);
    if !frames.remainder().is_empty() {
        return Err("WAV ends with an incomplete interleaved audio frame".into());
    }
    let mono = frames
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    Ok((sample_rate, mono))
}

fn write_pcm_wav(path: &PathBuf, pcm: &[u8]) -> Result<(), Box<dyn Error>> {
    let data_len = u32::try_from(pcm.len())?;
    let riff_len = data_len.checked_add(36).ok_or("WAV file is too large")?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if path.exists() {
                format!("WAV output already exists: {}", path.display())
            } else {
                error.to_string()
            }
        })?;
    file.write_all(b"RIFF")?;
    file.write_all(&riff_len.to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16_u32.to_le_bytes())?;
    file.write_all(&1_u16.to_le_bytes())?;
    file.write_all(&1_u16.to_le_bytes())?;
    file.write_all(&(16_000_u32).to_le_bytes())?;
    file.write_all(&(32_000_u32).to_le_bytes())?;
    file.write_all(&2_u16.to_le_bytes())?;
    file.write_all(&16_u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_len.to_le_bytes())?;
    file.write_all(pcm)?;
    file.flush()?;
    Ok(())
}
