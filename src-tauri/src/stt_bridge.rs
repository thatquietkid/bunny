use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use stt_protocol::{
    ClientMessage, Message, ServerMessage, CHANNELS, PCM_SAMPLES_PER_CHUNK, PROTOCOL_VERSION,
    SAMPLE_RATE_HZ,
};
use tauri::{AppHandle, Emitter};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    sync::mpsc::{self, Receiver, Sender, UnboundedSender},
    time,
};

use crate::transcript_contract::{TranscriptEvent, TRANSCRIPT_EVENT};

// One bounded queue can hold about 61 seconds of 20 ms chunks. This matches
// the worker's clip limit while absorbing short worker scheduling delays.
const BRIDGE_QUEUE_CAPACITY: usize = 3_072;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PIPE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

// Keep the fixed-size PCM frame inline: this avoids allocating once per chunk
// and the queue is bounded to a known maximum memory footprint.
#[allow(clippy::large_enum_variant)]
enum CommandMessage {
    Start(u64),
    Pcm(u64, [u8; stt_protocol::PCM_BYTES_PER_CHUNK]),
    Finish(u64),
    Cancel(u64),
}

#[derive(Clone)]
pub struct SttBridge {
    sender: Sender<CommandMessage>,
    dropped_pcm_chunks: Arc<AtomicU64>,
}

impl SttBridge {
    pub fn new(app: AppHandle) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel(BRIDGE_QUEUE_CAPACITY);
        let dropped_pcm_chunks = Arc::new(AtomicU64::new(0));
        let worker_dropped_pcm_chunks = Arc::clone(&dropped_pcm_chunks);
        thread::Builder::new()
            .name("stt-bridge".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        eprintln!("Unable to start STT bridge runtime: {error}");
                        return;
                    }
                };
                runtime.block_on(bridge_loop(app, receiver, worker_dropped_pcm_chunks));
            })
            .map_err(|error| format!("Unable to start STT bridge: {error}"))?;
        Ok(Self {
            sender,
            dropped_pcm_chunks,
        })
    }

    pub fn start(&self, session_id: u64) -> Result<(), String> {
        self.dropped_pcm_chunks.store(0, Ordering::Relaxed);
        self.sender
            .try_send(CommandMessage::Start(session_id))
            .map_err(|error| format!("STT queue is unavailable: {error}"))
    }

    pub fn pcm(&self, session_id: u64, bytes: [u8; stt_protocol::PCM_BYTES_PER_CHUNK]) {
        // This runs on the PCM pump, away from CPAL. If the bounded queue is
        // full, discard the newest complete 20 ms chunk.
        match self.sender.try_send(CommandMessage::Pcm(session_id, bytes)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.dropped_pcm_chunks.fetch_add(1, Ordering::Relaxed);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                    eprintln!("STT bridge rejected a PCM packet for session {session_id}: its worker queue is closed.");
                }
            }
        }
    }

    pub fn finish(&self, session_id: u64) -> Result<(), String> {
        self.sender
            .blocking_send(CommandMessage::Finish(session_id))
            .map_err(|error| format!("STT bridge stopped before finish: {error}"))
    }

    pub fn cancel(&self, session_id: u64) -> Result<(), String> {
        self.sender
            .blocking_send(CommandMessage::Cancel(session_id))
            .map_err(|error| format!("STT bridge stopped before cancel: {error}"))
    }
}

struct Connection {
    writer: tokio::io::WriteHalf<NamedPipeClient>,
    child: Child,
    written_pcm_chunks: u64,
}

enum WorkerEvent {
    Message(ServerMessage),
    Disconnected(String),
}

async fn bridge_loop(
    app: AppHandle,
    mut receiver: Receiver<CommandMessage>,
    dropped_pcm_chunks: Arc<AtomicU64>,
) {
    let (event_sender, mut event_receiver) = mpsc::unbounded_channel();
    let mut connection: Option<Connection> = None;
    let mut connection_revision = 0_u64;
    let mut active_session = None;
    let mut failed_sessions = HashSet::new();
    let mut forwarded_pcm_chunks = 0_u64;

    loop {
        tokio::select! {
            command = receiver.recv() => {
                let Some(command) = command else { break };
                let session_id = match &command {
                    CommandMessage::Start(id)
                    | CommandMessage::Pcm(id, _)
                    | CommandMessage::Finish(id)
                    | CommandMessage::Cancel(id) => *id,
                };

                if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                    match &command {
                        CommandMessage::Start(id) => {
                            forwarded_pcm_chunks = 0;
                            eprintln!("STT bridge received start for session {id}.");
                        }
                        CommandMessage::Pcm(_, _) => {
                            forwarded_pcm_chunks += 1;
                            if forwarded_pcm_chunks <= 5 {
                                eprintln!("STT bridge received PCM packet {forwarded_pcm_chunks} from the audio adapter.");
                            }
                        }
                        CommandMessage::Finish(id) => eprintln!(
                            "STT bridge received finish for session {id} after forwarding {forwarded_pcm_chunks} PCM chunks; {} dropped because its bounded queue was full.",
                            dropped_pcm_chunks.load(Ordering::Relaxed)
                        ),
                        CommandMessage::Cancel(id) => eprintln!("STT bridge received cancel for session {id}."),
                    }
                }

                if matches!(command, CommandMessage::Start(_)) {
                    let revision = crate::settings::revision();
                    if connection.is_some() && revision != connection_revision {
                        drop_connection(&mut connection);
                    }
                }

                if matches!(command, CommandMessage::Start(_)) && connection.is_none() {
                    failed_sessions.remove(&session_id);
                    connection_revision = crate::settings::revision();
                    match connect_worker(event_sender.clone()).await {
                        Ok(next) => {
                            if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                                eprintln!("STT worker connected.");
                            }
                            connection = Some(next);
                        }
                        Err(message) => {
                            failed_sessions.insert(session_id);
                            publish(&app, TranscriptEvent::Failed {
                                session_id: Some(session_id),
                                message,
                            });
                            continue;
                        }
                    }
                }

                let Some(active_connection) = connection.as_mut() else {
                    if !matches!(command, CommandMessage::Start(_))
                        && should_report_missing_connection(&failed_sessions, session_id)
                    {
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            eprintln!("STT bridge has no live worker connection for session {session_id}.");
                        }
                        publish(&app, TranscriptEvent::Failed {
                            session_id: Some(session_id),
                            message: "Speech recognizer is not connected.".into(),
                        });
                        failed_sessions.insert(session_id);
                    }
                    continue;
                };

                let packet = match command {
                    CommandMessage::Start(session_id) => {
                        active_session = Some(session_id);
                        Message::Client(ClientMessage::Start { session_id })
                    }
                    CommandMessage::Pcm(session_id, bytes) => {
                        Message::Client(ClientMessage::Pcm { session_id, bytes })
                    }
                    CommandMessage::Finish(session_id) => {
                        Message::Client(ClientMessage::Finish { session_id })
                    }
                    CommandMessage::Cancel(session_id) => {
                        active_session = None;
                        Message::Client(ClientMessage::Cancel { session_id })
                    }
                };

                let is_pcm = matches!(&packet, Message::Client(ClientMessage::Pcm { .. }));
                if is_pcm
                    && env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some()
                    && active_connection.written_pcm_chunks < 5
                {
                    eprintln!("STT bridge writing PCM packet {} to the worker.", active_connection.written_pcm_chunks + 1);
                }

                let write_result = time::timeout(
                    PIPE_WRITE_TIMEOUT,
                    write_message(&mut active_connection.writer, &packet),
                )
                .await;
                match write_result {
                    Ok(Ok(())) => {
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            match &packet {
                                Message::Client(ClientMessage::Pcm { .. }) => {
                                    active_connection.written_pcm_chunks += 1;
                                    if active_connection.written_pcm_chunks <= 5 {
                                        eprintln!("STT bridge wrote PCM packet {} to the worker.", active_connection.written_pcm_chunks);
                                    }
                                    if active_connection.written_pcm_chunks % 25 == 0 {
                                        eprintln!("STT bridge wrote {} PCM packets to worker.", active_connection.written_pcm_chunks);
                                    }
                                }
                                Message::Client(ClientMessage::Finish { .. }) => {
                                    eprintln!("STT finish packet sent to worker for session {session_id}.");
                                }
                                _ => {}
                            }
                        } else if is_pcm {
                            active_connection.written_pcm_chunks += 1;
                        }
                    }
                    Ok(Err(error)) => {
                        let packet_kind = packet_kind(&packet);
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            eprintln!("STT bridge failed writing {packet_kind} packet for session {session_id}: {error}");
                        }
                        publish(&app, TranscriptEvent::Failed {
                            session_id: Some(session_id),
                            message: format!("Speech recognizer connection failed: {error}"),
                        });
                        failed_sessions.insert(session_id);
                        drop_connection(&mut connection);
                        active_session = None;
                    }
                    Err(_) => {
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            eprintln!("STT bridge timed out writing {} packet for session {session_id}.", packet_kind(&packet));
                        }
                        publish(&app, TranscriptEvent::Failed {
                            session_id: Some(session_id),
                            message: "Speech recognizer stopped accepting audio.".into(),
                        });
                        failed_sessions.insert(session_id);
                        drop_connection(&mut connection);
                        active_session = None;
                    }
                }
            }
            event = event_receiver.recv() => {
                match event {
                    Some(WorkerEvent::Message(ServerMessage::Partial { session_id, text })) => {
                        log_transcript_if_enabled("partial", session_id, &text);
                        publish(&app, TranscriptEvent::Partial { session_id, text });
                    }
                    Some(WorkerEvent::Message(ServerMessage::Final { session_id, text })) => {
                        log_transcript_if_enabled("final", session_id, &text);
                        if active_session == Some(session_id) { active_session = None; }
                        publish(&app, TranscriptEvent::Final { session_id, text: text.clone() });
                        crate::laya_bridge::classify_final(&app, session_id, &text);
                    }
                    Some(WorkerEvent::Message(ServerMessage::Failed { session_id, message })) => {
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            eprintln!("STT error for session {session_id:?}: {message}");
                        }
                        if let Some(id) = session_id {
                            if active_session == Some(id) { active_session = None; }
                        }
                        publish(&app, TranscriptEvent::Failed { session_id, message });
                    }
                    Some(WorkerEvent::Message(_)) => {}
                    Some(WorkerEvent::Disconnected(message)) => {
                        if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
                            eprintln!("STT worker pipe disconnected: {message}");
                        }
                        drop_connection(&mut connection);
                        if let Some(session_id) = active_session.take() {
                            failed_sessions.insert(session_id);
                            publish(&app, TranscriptEvent::Failed {
                                session_id: Some(session_id),
                                message: "Speech recognizer disconnected.".into(),
                            });
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

fn should_report_missing_connection(failed_sessions: &HashSet<u64>, session_id: u64) -> bool {
    !failed_sessions.contains(&session_id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    #[test]
    fn does_not_replace_startup_failure_with_not_connected_error() {
        let mut failed_sessions = HashSet::new();
        failed_sessions.insert(7);

        assert!(!super::should_report_missing_connection(
            &failed_sessions,
            7
        ));
        assert!(super::should_report_missing_connection(&failed_sessions, 8));
    }
}

async fn connect_worker(event_sender: UnboundedSender<WorkerEvent>) -> Result<Connection, String> {
    let worker = locate_worker()?;
    let debug_stt = env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some();
    let settings = crate::settings::snapshot();
    let Some(api_key) = settings
        .gnani_key
        .clone()
        .filter(|key| !key.trim().is_empty())
    else {
        return Err("Add your Gnani API key in Island Settings to use voice.".into());
    };
    let endpoint = settings.config.gnani_endpoint.clone();

    let pipe_name = format!(r"\\.\pipe\life-inbox-stt-{}", std::process::id());
    let mut command = Command::new(worker);
    command
        .arg("--provider")
        .arg("gnani")
        .arg("--endpoint")
        .arg(&endpoint)
        .arg("--pipe")
        .arg(&pipe_name)
        // The key is passed to the worker process only. It is never written to
        // disk and never enters the webview.
        .env("GNANI_API_KEY", api_key);
    let mut child = Some(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if debug_stt {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .map_err(|error| format!("Unable to launch speech recognizer: {error}"))?,
    );

    let connect_result = async {
        let deadline = time::Instant::now() + CONNECT_TIMEOUT;
        let mut client = loop {
            match ClientOptions::new().open(&pipe_name) {
                Ok(client) => break client,
                Err(error) if time::Instant::now() < deadline => {
                    if let Some(status) = child
                        .as_mut()
                        .expect("worker child exists")
                        .try_wait()
                        .map_err(|e| e.to_string())?
                    {
                        return Err(format!(
                            "Speech recognizer exited during startup ({status})."
                        ));
                    }
                    let _ = error;
                    time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => {
                    return Err(format!("Unable to connect to speech recognizer: {error}"))
                }
            }
        };

        let hello = Message::Client(ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            samples_per_chunk: PCM_SAMPLES_PER_CHUNK as u16,
        });
        time::timeout(CONNECT_TIMEOUT, write_message(&mut client, &hello))
            .await
            .map_err(|_| "Speech recognizer handshake write timed out.".to_string())?
            .map_err(|error| format!("STT handshake write failed: {error}"))?;
        let ready = time::timeout(CONNECT_TIMEOUT, read_message(&mut client))
            .await
            .map_err(|_| "Speech recognizer handshake read timed out.".to_string())?
            .map_err(|error| format!("STT handshake read failed: {error}"))?;
        match ready {
            Message::Server(ServerMessage::Ready { version }) if version == PROTOCOL_VERSION => {}
            Message::Server(ServerMessage::Failed { message, .. }) => return Err(message),
            _ => return Err("Speech recognizer returned an invalid handshake.".into()),
        }

        let (mut reader, writer) = tokio::io::split(client);
        tokio::spawn(async move {
            loop {
                match read_message(&mut reader).await {
                    Ok(Message::Server(message @ ServerMessage::Partial { .. }))
                    | Ok(Message::Server(message @ ServerMessage::Final { .. }))
                    | Ok(Message::Server(message @ ServerMessage::Failed { .. })) => {
                        let _ = event_sender.send(WorkerEvent::Message(message));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = event_sender.send(WorkerEvent::Disconnected(error.to_string()));
                        break;
                    }
                }
            }
        });
        Ok(Connection {
            writer,
            child: child.take().expect("worker child exists until connected"),
            written_pcm_chunks: 0,
        })
    }
    .await;

    match connect_result {
        Ok(connection) => Ok(connection),
        Err(message) => {
            if let Some(mut child) = child {
                let _ = child.kill();
            }
            Err(message)
        }
    }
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
    let mut packet = Vec::with_capacity(stt_protocol::PCM_BYTES_PER_CHUNK + 16);
    message.write_to(&mut packet)?;
    writer.write_all(&packet).await?;
    writer.flush().await
}

fn drop_connection(connection: &mut Option<Connection>) {
    if let Some(mut stale) = connection.take() {
        let _ = stale.child.kill();
    }
}

fn packet_kind(packet: &Message) -> &'static str {
    match packet {
        Message::Client(ClientMessage::Start { .. }) => "start",
        Message::Client(ClientMessage::Pcm { .. }) => "PCM",
        Message::Client(ClientMessage::Finish { .. }) => "finish",
        Message::Client(ClientMessage::Cancel { .. }) => "cancel",
        _ => "control",
    }
}

fn locate_worker() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("ISLAND_STT_WORKER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "ISLAND_STT_WORKER does not point to a file: {}",
            path.display()
        ));
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe = env::current_exe().map_err(|error| error.to_string())?;
    [
        manifest.join("../stt-worker/target/debug/stt-worker.exe"),
        manifest.join("../stt-worker/target/release/stt-worker.exe"),
        exe.with_file_name("stt-worker.exe"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| "STT worker is missing; build stt-worker or set ISLAND_STT_WORKER.".into())
}

fn publish(app: &AppHandle, event: TranscriptEvent) {
    let _ = app.emit(TRANSCRIPT_EVENT, event);
}

fn log_transcript_if_enabled(kind: &str, session_id: u64, text: &str) {
    if env::var_os("ISLAND_STT_LOG_TRANSCRIPTS").is_some() {
        eprintln!(
            "STT {kind} transcript received for session {session_id} ({} characters).",
            text.chars().count()
        );
    }
}
