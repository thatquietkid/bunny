import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export interface NativeSessionStatus {
  phase: "idle" | "arming" | "recording" | "stopping";
  severity: "none" | "notice" | "error";
  message?: string | null;
}

export type SessionStatusListener = (status: NativeSessionStatus) => void;

export type TranscriptEvent =
  | { kind: "partial"; sessionId: number; text: string }
  | { kind: "final"; sessionId: number; text: string }
  | { kind: "failed"; sessionId: number | null; message: string };

export type AgentEvent =
  | { kind: "thinking"; sessionId: number }
  | { kind: "classified"; sessionId: number; intent: string; confidence: number; tier: string }
  | { kind: "acting"; sessionId: number; tool: string; tier: string }
  | { kind: "toolResult"; sessionId: number; tool: string; display: string; undoId: number | null; tier: string }
  | { kind: "approvalPending"; sessionId: number; approvalId: number; tool: string; summary: string; expiresInMs: number; tier: string }
  | { kind: "appDisambiguation"; sessionId: number; disambiguationId: number; query: string; candidates: AppDisambiguationCandidate[]; expiresInMs: number; tier: string }
  | { kind: "responseDelta"; sessionId: number; text: string }
  | { kind: "responseComplete"; sessionId: number; text: string; tier: string }
  | { kind: "clarify"; sessionId: number; message: string; tier: string }
  | { kind: "privacyMasked"; sessionId: number; redactions: number }
  | { kind: "error"; sessionId: number; message: string; tier: string }
  | { kind: "cancelled"; sessionId: number }
  | { kind: "timerFinished"; timerId: number; label: string | null };

export interface AppDisambiguationCandidate {
  name: string;
  source: string;
  lastUsed: number;
  useCount: number;
}

export interface AudioLevelEvent {
  sessionId: number;
  level: number; // 0-255
}

export interface DiagnosticComponent {
  name: string;
  available: boolean;
  details: string;
}

export interface BudgetStatus {
  stage: string;
  budget_ms: number;
  p50_ms: number | null;
  p95_ms: number | null;
  exceeded: boolean;
  severity: "ok" | "warning" | "critical";
}

export interface DiagnosticReport {
  tier0_rules: DiagnosticComponent & { latency_ms: string; patterns: number };
  tier1_classifier: DiagnosticComponent & { latency_ms: string; threshold: number; backend: string };
  tier2_planner: DiagnosticComponent & { max_steps: number; max_depth: number; parallel_execution: boolean };
  tools: DiagnosticComponent & { count: number; names: string[] };
  privacy: DiagnosticComponent & { placeholders: string[] };
  timer_backend: DiagnosticComponent;
  undo: DiagnosticComponent & { window_seconds: number; capacity: number };
  approval: DiagnosticComponent & { window_seconds: number; max_pending: number };
  stt: DiagnosticComponent & { provider: string; endpoint: string };
  llm: DiagnosticComponent & { model: string; endpoint: string };
  /// Per-stage latency budgets and p50/p95 status
  budget_status: Record<string, BudgetStatus>;
  /// Overall router hit rate percentage
  router_hit_rate: number;
  /// Minimum acceptable router hit rate
  min_router_hit_rate: number;
}

export async function getSessionStatus(): Promise<NativeSessionStatus | null> {
  if (!isTauri()) {
    return null;
  }

  return invoke<NativeSessionStatus>("session_status");
}

export async function subscribeToSessionStatus(listener: SessionStatusListener): Promise<() => void> {
  if (!isTauri()) {
    return () => undefined;
  }

  return listen<NativeSessionStatus>("island://session-status", (event) => listener(event.payload));
}

export async function subscribeToTranscript(
  listener: (event: TranscriptEvent) => void,
): Promise<() => void> {
  if (!isTauri()) {
    return () => undefined;
  }
  return listen<TranscriptEvent>("island://transcript", (event) => listener(event.payload));
}

export async function subscribeToAgent(
  listener: (event: AgentEvent) => void,
): Promise<() => void> {
  if (!isTauri()) {
    return () => undefined;
  }
  return listen<AgentEvent>("island://agent", (event) => listener(event.payload));
}

export async function subscribeToAudioLevel(
  listener: (event: AudioLevelEvent) => void,
): Promise<() => void> {
  if (!isTauri()) {
    return () => undefined;
  }
  return listen<AudioLevelEvent>("island://audio-level", (event) => listener(event.payload));
}

export async function getDiagnostics(): Promise<DiagnosticReport | null> {
  if (!isTauri()) {
    return null;
  }
  return invoke<DiagnosticReport>("get_diagnostics");
}

export async function getBudgetStatus(): Promise<{ budget_status: Record<string, BudgetStatus>; router_hit_rate: number; min_router_hit_rate: number } | null> {
  if (!isTauri()) {
    return null;
  }
  return invoke<{ budget_status: Record<string, BudgetStatus>; router_hit_rate: number; min_router_hit_rate: number }>("get_budget_status");
}

export async function demoTranscript(sessionId: number, transcript: string): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("demo_transcript", { sessionId, transcript });
}

/** Start voice input from the pill's orb, mirroring the Ctrl+Space press edge. */
export async function startVoiceInput(): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("start_voice_input");
}

/** Stop voice input from the pill's orb, mirroring the Ctrl+Space release edge. */
export async function stopVoiceInput(): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("stop_voice_input");
}

/** Answer a held action. Until this resolves true, nothing destructive ran. */
export async function respondToApproval(
  sessionId: number,
  approvalId: number,
  approve: boolean,
): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>(approve ? "approve_action" : "reject_action", { sessionId, approvalId });
}

/** Select an app from the disambiguation list. */
export async function selectApp(
  sessionId: number,
  disambiguationId: number,
  index: number,
): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("select_app", { sessionId, disambiguationId, index });
}

/** Cancel the disambiguation prompt. */
export async function cancelDisambiguation(
  sessionId: number,
  disambiguationId: number,
): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("cancel_disambiguation", { sessionId, disambiguationId });
}

export async function setDemoLayout(open: boolean): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("set_demo_layout", { open });
}