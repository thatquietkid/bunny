use std::env;
use std::error::Error;
use std::time::{Duration, Instant};

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use stt_protocol::{
    CHANNELS, ClientMessage, Message, PCM_SAMPLES_PER_CHUNK, PROTOCOL_VERSION, SAMPLE_RATE_HZ,
    ServerMessage,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

const DEFAULT_PIPE: &str = r"\\.\pipe\life-inbox-stt";
const IDLE_EXIT: Duration = Duration::from_secs(180);
const GNANI_ENDPOINT: &str = "https://api.vachana.ai/stt/v3";
const MAX_CLIP_BYTES: usize = SAMPLE_RATE_HZ as usize * 2 * 60;

struct ModelPaths {
    pipe: String,
    endpoint: String,
}

enum Backend {
    Gnani {
        client: reqwest::Client,
        api_key: String,
        endpoint: String,
    },
}

enum ActiveStream {
    Gnani {
        id: u64,
        pcm: Vec<u8>,
        over_limit: bool,
    },
}

impl ActiveStream {
    fn id(&self) -> u64 {
        match self {
            Self::Gnani { id, .. } => *id,
        }
    }
}

#[derive(Deserialize)]
struct GnaniResponse {
    success: bool,
    transcript: Option<String>,
    error: Option<GnaniError>,
}

#[derive(Deserialize)]
struct GnaniError {
    message: String,
}

fn main() -> Result<(), Box<dyn Error>> {
    let paths = parse_args()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(run(paths))
}

fn parse_args() -> Result<ModelPaths, Box<dyn Error>> {
    let mut pipe = DEFAULT_PIPE.to_string();
    let mut endpoint = GNANI_ENDPOINT.to_string();
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--pipe" => pipe = value,
            "--endpoint" => endpoint = value,
            "--provider" if value == "gnani" => {}
            "--provider" => return Err("only the gnani provider is supported".into()),
            _ => return Err(format!("unknown argument {flag}").into()),
        }
    }
    Ok(ModelPaths { pipe, endpoint })
}

async fn run(paths: ModelPaths) -> Result<(), Box<dyn Error>> {
    let api_key = env::var("GNANI_API_KEY").map_err(|_| "GNANI_API_KEY is required")?;
    if api_key.trim().is_empty() {
        return Err("GNANI_API_KEY is empty".into());
    }
    eprintln!("Gnani English speech recognition selected.");
    let backend = Backend::Gnani {
        client: reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .build()?,
        api_key,
        endpoint: paths.endpoint.clone(),
    };
    let mut last_activity = Instant::now();
    let mut first_pipe_instance = true;

    loop {
        let server = ServerOptions::new()
            .first_pipe_instance(first_pipe_instance)
            .create(&paths.pipe)?;
        first_pipe_instance = false;
        eprintln!("Listening on named pipe: {}", paths.pipe);

        let remaining = IDLE_EXIT.saturating_sub(last_activity.elapsed());
        if remaining.is_zero() {
            return Ok(());
        }
        let connected = tokio::time::timeout(remaining, server.connect()).await;
        let mut pipe = match connected {
            Ok(Ok(())) => server,
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => return Ok(()),
        };

        let hello = read_message(&mut pipe).await?;
        match hello {
            Message::Client(ClientMessage::Hello {
                version,
                sample_rate_hz,
                channels,
                samples_per_chunk,
            }) if version == PROTOCOL_VERSION
                && sample_rate_hz == SAMPLE_RATE_HZ
                && channels == CHANNELS
                && samples_per_chunk as usize == PCM_SAMPLES_PER_CHUNK =>
            {
                write_message(
                    &mut pipe,
                    &Message::Server(ServerMessage::Ready {
                        version: PROTOCOL_VERSION,
                    }),
                )
                .await?;
            }
            Message::Client(ClientMessage::Hello { .. }) => {
                write_message(
                    &mut pipe,
                    &Message::Server(ServerMessage::Failed {
                        session_id: None,
                        message: "Unsupported STT protocol or PCM format.".into(),
                    }),
                )
                .await?;
                continue;
            }
            _ => {
                write_message(
                    &mut pipe,
                    &Message::Server(ServerMessage::Failed {
                        session_id: None,
                        message: "Expected protocol Hello as the first packet.".into(),
                    }),
                )
                .await?;
                continue;
            }
        }

        let mut active: Option<ActiveStream> = None;
        let mut received_pcm_chunks = 0_u64;
        loop {
            let remaining = IDLE_EXIT.saturating_sub(last_activity.elapsed());
            if remaining.is_zero() {
                return Ok(());
            }
            let next = tokio::time::timeout(remaining, read_message(&mut pipe)).await;
            let message = match next {
                Ok(Ok(message)) => message,
                Ok(Err(error)) => {
                    debug_stt(|| format!("STT worker pipe read failed: {error}"));
                    break;
                }
                Err(_) => return Ok(()),
            };
            last_activity = Instant::now();

            match message {
                Message::Client(ClientMessage::Start { session_id }) if active.is_none() => {
                    debug_stt(|| format!("STT worker started session {session_id}."));
                    active = Some(ActiveStream::Gnani {
                        id: session_id,
                        pcm: Vec::with_capacity(SAMPLE_RATE_HZ as usize * 2 * 10),
                        over_limit: false,
                    });
                    write_message(
                        &mut pipe,
                        &Message::Server(ServerMessage::Started { session_id }),
                    )
                    .await?;
                }
                Message::Client(ClientMessage::Pcm { session_id, bytes }) => {
                    received_pcm_chunks += 1;
                    if received_pcm_chunks <= 5 {
                        debug_stt(|| {
                            format!("STT worker received PCM packet {received_pcm_chunks}.")
                        });
                    }
                    if received_pcm_chunks.is_multiple_of(25) {
                        debug_stt(|| {
                            format!("STT worker received {received_pcm_chunks} PCM packets.")
                        });
                    }
                    let Some(active_stream) = active.as_mut() else {
                        send_failed(
                            &mut pipe,
                            Some(session_id),
                            "No active recognition session.",
                        )
                        .await?;
                        continue;
                    };
                    if active_stream.id() != session_id {
                        send_failed(
                            &mut pipe,
                            Some(session_id),
                            "PCM session id does not match.",
                        )
                        .await?;
                        continue;
                    }
                    let ActiveStream::Gnani {
                        pcm, over_limit, ..
                    } = active_stream;
                    if !*over_limit {
                        if pcm.len().saturating_add(bytes.len()) > MAX_CLIP_BYTES {
                            *over_limit = true;
                        } else {
                            pcm.extend_from_slice(&bytes);
                        }
                    }
                }
                Message::Client(ClientMessage::Finish { session_id }) => {
                    debug_stt(|| format!("STT worker received finish for session {session_id}."));
                    let Some(active_stream) = active.take() else {
                        send_failed(
                            &mut pipe,
                            Some(session_id),
                            "No active recognition session.",
                        )
                        .await?;
                        continue;
                    };
                    if active_stream.id() != session_id {
                        active = Some(active_stream);
                        send_failed(
                            &mut pipe,
                            Some(session_id),
                            "Finish session id does not match.",
                        )
                        .await?;
                        continue;
                    }
                    let text_result = match (active_stream, &backend) {
                        (
                            ActiveStream::Gnani {
                                pcm, over_limit, ..
                            },
                            Backend::Gnani {
                                client,
                                api_key,
                                endpoint,
                            },
                        ) => {
                            debug_stt(|| {
                                format!(
                                    "Gnani clip ready: {} PCM bytes ({} ms).",
                                    pcm.len(),
                                    pcm.len() as u64 * 1000 / (SAMPLE_RATE_HZ as u64 * 2)
                                )
                            });
                            if over_limit {
                                Err("Recording exceeded Gnani's 60-second audio limit.".to_string())
                            } else {
                                transcribe_gnani(client, api_key, endpoint, pcm).await
                            }
                        }
                    };
                    match text_result {
                        Ok(text) => {
                            debug_stt(|| {
                                format!("[Gnani STT] Transcript (session {session_id}): {text}")
                            });
                            write_message(
                                &mut pipe,
                                &Message::Server(ServerMessage::Final { session_id, text }),
                            )
                            .await?;
                        }
                        Err(message) => {
                            debug_stt(|| format!("STT failed session {session_id}: {message}"));
                            send_failed(&mut pipe, Some(session_id), &message).await?;
                        }
                    }
                }
                Message::Client(ClientMessage::Cancel { session_id }) => {
                    if active
                        .as_ref()
                        .as_ref()
                        .is_some_and(|stream| stream.id() == session_id)
                    {
                        active = None;
                    }
                }
                Message::Client(ClientMessage::Ping) => {
                    write_message(&mut pipe, &Message::Server(ServerMessage::Pong)).await?;
                }
                Message::Client(ClientMessage::Shutdown) => return Ok(()),
                Message::Client(ClientMessage::Start { session_id }) => {
                    send_failed(
                        &mut pipe,
                        Some(session_id),
                        "A recognition session is already active.",
                    )
                    .await?;
                }
                Message::Client(ClientMessage::Hello { .. }) => {
                    send_failed(&mut pipe, None, "Hello is only valid as the first packet.")
                        .await?;
                    break;
                }
                Message::Server(_) => {
                    send_failed(&mut pipe, None, "Client sent a server-only packet.").await?;
                    break;
                }
            }
        }
    }
}

async fn transcribe_gnani(
    client: &reqwest::Client,
    api_key: &str,
    endpoint: &str,
    pcm: Vec<u8>,
) -> Result<String, String> {
    let started = Instant::now();
    debug_stt(|| "Submitting audio to Gnani.".to_string());
    let wav = pcm_to_wav(&pcm)?;
    let audio = Part::bytes(wav)
        .file_name("recording.wav")
        .mime_str("audio/wav")
        .map_err(|error| format!("Unable to prepare the audio clip: {error}"))?;
    let form = Form::new()
        .part("audio_file", audio)
        .text("language_code", "en-IN")
        .text("format", "transcribe");

    let response = client
        .post(endpoint)
        .header("X-API-Key-ID", api_key)
        .multipart(form)
        .send()
        .await
        .map_err(|error| format!("Speech recognition request failed: {error}"))?;
    let status = response.status();
    debug_stt(|| {
        format!(
            "Gnani responded with HTTP {status} after {:.1}s.",
            started.elapsed().as_secs_f32()
        )
    });
    let body = response.json::<GnaniResponse>().await.map_err(|error| {
        format!("Speech recognition returned an invalid response ({status}): {error}")
    })?;

    if !status.is_success() || !body.success {
        return Err(body
            .error
            .map(|error| error.message)
            .unwrap_or_else(|| format!("Speech recognition service returned HTTP {status}.")));
    }
    let transcript = body.transcript.unwrap_or_default();
    if transcript.len() > stt_protocol::MAX_TEXT_BYTES {
        return Err("Speech recognition transcript exceeded the supported size.".into());
    }
    Ok(transcript)
}

fn debug_stt(message: impl FnOnce() -> String) {
    if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
        eprintln!("{}", message());
    }
}

fn pcm_to_wav(pcm: &[u8]) -> Result<Vec<u8>, String> {
    let data_len = u32::try_from(pcm.len())
        .map_err(|_| "Recording is too large to package as WAV.".to_string())?;
    let riff_len = data_len
        .checked_add(36)
        .ok_or_else(|| "Recording is too large to package as WAV.".to_string())?;
    let byte_rate = SAMPLE_RATE_HZ * 2;
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&(CHANNELS as u16).to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE_HZ.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    Ok(wav)
}

async fn send_failed(
    pipe: &mut NamedPipeServer,
    session_id: Option<u64>,
    message: &str,
) -> Result<(), Box<dyn Error>> {
    write_message(
        pipe,
        &Message::Server(ServerMessage::Failed {
            session_id,
            message: message.to_string(),
        }),
    )
    .await?;
    Ok(())
}

async fn read_message(reader: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Message> {
    let mut length = [0_u8; 4];
    reader.read_exact(&mut length).await?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > stt_protocol::MAX_PACKET_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid STT packet length",
        ));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).await?;
    Message::decode_payload(&payload)
}

async fn write_message(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &Message,
) -> std::io::Result<()> {
    let payload = message.encode_payload()?;
    let length = u32::try_from(payload.len()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "STT packet is too large")
    })?;
    writer.write_all(&length.to_le_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await
}
