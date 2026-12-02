use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

fn fixture_path(label: &str) -> PathBuf {
    let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "audio-engine-{label}-{}-{id}.wav",
        std::process::id()
    ))
}

fn write_stereo_44100_wav(path: &PathBuf) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..44_100 {
        let sample = ((frame as f32 * 0.05).sin() * i16::MAX as f32) as i16;
        writer.write_sample(sample).unwrap();
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn run_replay(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_audio-engine"))
        .args(args)
        .output()
        .unwrap()
}

fn write_incomplete_stereo_wav(path: &PathBuf) {
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(b"RIFF").unwrap();
    file.write_all(&38_u32.to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16_u32.to_le_bytes()).unwrap();
    file.write_all(&1_u16.to_le_bytes()).unwrap();
    file.write_all(&2_u16.to_le_bytes()).unwrap();
    file.write_all(&48_000_u32.to_le_bytes()).unwrap();
    file.write_all(&192_000_u32.to_le_bytes()).unwrap();
    file.write_all(&4_u16.to_le_bytes()).unwrap();
    file.write_all(&16_u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&2_u32.to_le_bytes()).unwrap();
    file.write_all(&100_i16.to_le_bytes()).unwrap();
}

#[test]
fn replays_stereo_44100_wav_through_the_production_resampler() {
    let input = fixture_path("replay-input");
    let debug = fixture_path("replay-debug");
    write_stereo_44100_wav(&input);

    let output = run_replay(&[
        "--wav-replay",
        input.to_str().unwrap(),
        "--wav-debug",
        debug.to_str().unwrap(),
    ]);

    let _ = std::fs::remove_file(&input);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Processed 44100 input frames"), "{stdout}");
    assert!(
        stdout.contains("delivered 50 complete 20 ms PCM chunks"),
        "{stdout}"
    );
    let debug_reader = hound::WavReader::open(&debug).unwrap();
    assert_eq!(debug_reader.spec().sample_rate, 16_000);
    assert_eq!(debug_reader.spec().channels, 1);
    assert_eq!(debug_reader.spec().bits_per_sample, 16);
    assert_eq!(debug_reader.duration(), 16_000);
    let _ = std::fs::remove_file(debug);
}

#[test]
fn replay_refuses_to_overwrite_an_existing_debug_wav() {
    let input = fixture_path("no-overwrite-input");
    let output_wav = fixture_path("no-overwrite-output");
    write_stereo_44100_wav(&input);
    std::fs::write(&output_wav, b"keep this file").unwrap();

    let output = run_replay(&[
        "--wav-replay",
        input.to_str().unwrap(),
        "--wav-debug",
        output_wav.to_str().unwrap(),
    ]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exists"));
    assert_eq!(std::fs::read(&output_wav).unwrap(), b"keep this file");
    let _ = std::fs::remove_file(input);
    let _ = std::fs::remove_file(output_wav);
}

#[test]
fn replay_rejects_a_malformed_wav_without_panicking() {
    let input = fixture_path("malformed");
    std::fs::write(&input, b"not a WAV file").unwrap();

    let output = run_replay(&["--wav-replay", input.to_str().unwrap()]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("Error:"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    let _ = std::fs::remove_file(input);
}

#[test]
fn replay_rejects_a_duration_argument_before_opening_the_wav() {
    let output = run_replay(&["--wav-replay", "missing.wav", "1000"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("duration cannot be used"), "{stderr}");
    assert!(!stderr.contains("missing.wav"), "{stderr}");
}

#[test]
fn replay_rejects_an_incomplete_stereo_frame() {
    let input = fixture_path("incomplete-frame");
    write_incomplete_stereo_wav(&input);

    let output = run_replay(&["--wav-replay", input.to_str().unwrap()]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid data chunk length"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    let _ = std::fs::remove_file(input);
}

#[test]
fn replay_accepts_float_wav_input() {
    let input = fixture_path("float-input");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for frame in 0..48_000 {
        writer
            .write_sample((std::f32::consts::TAU * frame as f32 * 440.0 / 48_000.0).sin())
            .unwrap();
    }
    writer.finalize().unwrap();

    let output = run_replay(&["--wav-replay", input.to_str().unwrap()]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Processed 48000 input frames"), "{stdout}");
    assert!(
        stdout.contains("delivered 50 complete 20 ms PCM chunks"),
        "{stdout}"
    );
    let _ = std::fs::remove_file(input);
}
