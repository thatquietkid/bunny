import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { LogicalSize } from "@tauri-apps/api/dpi";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Island } from "../features/island/Island";
import { defaultViewModel } from "../features/island/model";
import { isPreviewEnabled } from "../features/island/preview";
import { islandWindowSize } from "../features/island/windowGeometry";
import {
  getSessionStatus,
  subscribeToAgent,
  subscribeToSessionStatus,
  subscribeToTranscript,
  subscribeToAudioLevel,
  demoTranscript,
  getDiagnostics,
  getBudgetStatus,
  respondToApproval,
  selectApp,
  cancelDisambiguation,
  startVoiceInput,
  stopVoiceInput,
  setDemoLayout,
  type DiagnosticReport,
  type AudioLevelEvent,
  type AgentEvent,
  type AppDisambiguationCandidate,
  type BudgetStatus,
} from "../platform/sessionEvents";
import { sessionStatusToViewModel } from "../features/session/sessionView";

/** A risky action Island is holding until the user says yes. */
interface PendingApproval {
  sessionId: number;
  approvalId: number;
  summary: string;
}

/** An ambiguous app name where the user must pick one. */
interface PendingDisambiguation {
  sessionId: number;
  disambiguationId: number;
  query: string;
  candidates: AppDisambiguationCandidate[];
  expiresInMs: number;
}

/** How long a finished reply stays on the pill before it goes back to Ready. */
const RESPONSE_DWELL_MS = 4_000;

const DevelopmentStatePreview = import.meta.env.DEV
  ? lazy(async () => {
      const { StatePreview } = await import("../features/island/StatePreview");
      return { default: StatePreview };
    })
  : null;

function DemoPanel({
  demoText,
  setDemoText,
  onSubmit,
  onClose,
  diagnostics,
  diagnosticsOpen,
  diagnosticsError,
  setDiagnosticsOpen,
}: {
  demoText: string;
  setDemoText: (text: string) => void;
  onSubmit: (transcript: string) => void;
  onClose: () => void;
  diagnostics: DiagnosticReport | null;
  diagnosticsOpen: boolean;
  diagnosticsError: string | null;
  setDiagnosticsOpen: (open: boolean | ((open: boolean) => boolean)) => void;
}) {
  return (
    <div className="island__demo-panel" role="region" aria-label="Demo controls">
      <div className="island__demo-header">
        <div>
          <h3 className="island__demo-title">Demo mode</h3>
          <p className="island__demo-hint">Press Esc or Ctrl+D to close.</p>
        </div>
        <button
          type="button"
          className="island__demo-button island__demo-close"
          onClick={onClose}
        >
          Close
        </button>
      </div>

      <div className="island__demo-section">
        <h3 className="island__demo-title">Demo transcript input</h3>
        <p className="island__demo-hint">
          Type a spoken command and press Enter. It bypasses STT and goes
          straight through the Laya pipeline (Tier 0 → Tier 1 → Tier 2).
        </p>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const transcript = demoText.trim();
            if (!transcript) return;
            // Clear before running so pressing Enter again cannot resubmit the
            // same command while it is in flight.
            setDemoText("");
            onSubmit(transcript);
          }}
        >
          <input
            className="island__demo-input"
            type="text"
            value={demoText}
            onChange={(e) => setDemoText(e.target.value)}
            placeholder={'e.g. "Note: buy milk and eggs" or "Open Notepad"'}
            autoFocus
          />
          <button type="submit" className="island__demo-submit">
            Send
          </button>
        </form>
        <ul className="island__demo-examples">
          <li>"Open note pad" or "Open Chrome" → app.launch (Tier 0)</li>
          <li>"Type cheap flights in Chrome" → keyboard.type (Tier 0)</li>
          <li>"Write hello world on the opened notepad" → reuses the window (Tier 0)</li>
          <li>"Close Chrome" or "Close the browser tab" → app.close / browser.close_tab (Tier 0)</li>
          <li>"Delete the recent timer" → timer.cancel (Tier 0)</li>
          <li>"Note: buy milk and eggs" → notes.create (Tier 0)</li>
          <li>"Set a timer for 5 minutes" → timer.set (Tier 0)</li>
          <li>"Summarise the email on my clipboard" → clipboard.read + masking (Tier 2)</li>
          <li>"What's the capital of Peru?" → LLM (Tier 2)</li>
        </ul>
      </div>

      <div className="island__demo-section">
        <h3 className="island__demo-title">Diagnostics — component health</h3>
        <button
          className="island__demo-button"
          onClick={() => setDiagnosticsOpen((open) => !open)}
        >
          {diagnosticsOpen ? "Hide diagnostics" : "Show diagnostics"}
        </button>
        {diagnosticsOpen && diagnosticsError && (
          <p className="island__demo-hint" role="alert">
            {diagnosticsError}
          </p>
        )}
        {diagnosticsOpen && !diagnostics && !diagnosticsError && (
          <p className="island__demo-hint">Loading diagnostics…</p>
        )}
        {diagnosticsOpen && diagnostics && (
          <div className="island__diagnostics">
            <h4>Tier 0 — Rules engine</h4>
            <p>{diagnostics.tier0_rules.details}</p>
            <h4>Tier 1 — Classifier</h4>
            <p>
              Backend: {diagnostics.tier1_classifier.backend}, threshold{" "}
              {diagnostics.tier1_classifier.threshold}
            </p>
            <h4>Tier 2 — Bounded planner + DAG executor</h4>
            <p>
              Max {diagnostics.tier2_planner.max_steps} steps, depth{" "}
              {diagnostics.tier2_planner.max_depth}, parallel:{" "}
              {diagnostics.tier2_planner.parallel_execution ? "yes" : "no"}
            </p>
            <h4>Tools ({diagnostics.tools.count})</h4>
            <p>{diagnostics.tools.names.join(", ")}</p>
            <h4>Privacy — masking</h4>
            <p>
              {diagnostics.privacy.details} Placeholders: {diagnostics.privacy.placeholders.join(", ")}
            </p>
            <h4>Timer backend</h4>
            <p>
              {diagnostics.timer_backend.available ? "Windows Clock" : "In-app only"}
              {" — "}
              {diagnostics.timer_backend.details}
            </p>
            <h4>Undo</h4>
            <p>
              {diagnostics.undo.window_seconds}s window, capacity {diagnostics.undo.capacity}
            </p>
            <h4>Approval</h4>
            <p>
              {diagnostics.approval.window_seconds}s window, max {diagnostics.approval.max_pending} pending
            </p>
            <h4>STT</h4>
            <p>{diagnostics.stt.provider} ({diagnostics.stt.endpoint})</p>
            <h4>LLM</h4>
            <p>
              {diagnostics.llm.available ? "Configured" : "Not configured"}
              {" — "}
              {diagnostics.llm.model}
            </p>
            <p>{diagnostics.llm.endpoint}</p>
            <h4>Budget Status</h4>
            <p>Router hit rate: {diagnostics.router_hit_rate.toFixed(1)}% (min {diagnostics.min_router_hit_rate}%)</p>
            <ul>
              {Object.entries(diagnostics.budget_status).map(([stage, status]) => (
                <li key={stage}>
                  {stage}: p50 {status.p50_ms}ms / p95 {status.p95_ms}ms / budget {status.budget_ms}ms —{" "}
                  <span
                    style={{
                      color:
                        status.severity === "critical"
                          ? "#ef5350"
                          : status.severity === "warning"
                          ? "#ffa726"
                          : "#66bb6a",
                    }}
                  >
                    {status.severity}
                  </span>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </div>
  );
}

export function App() {
  const [model, setModel] = useState(() => defaultViewModel("idle"));
  const [demoMode, setDemoMode] = useState(false);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [diagnostics, setDiagnostics] = useState<DiagnosticReport | null>(null);
  const [diagnosticsError, setDiagnosticsError] = useState<string | null>(null);
  const [audioLevel, setAudioLevel] = useState(0);
  const [privacyNote, setPrivacyNote] = useState<string | null>(null);
  const [pendingApproval, setPendingApproval] = useState<PendingApproval | null>(null);
  const [pendingDisambiguation, setPendingDisambiguation] = useState<PendingDisambiguation | null>(null);
  const [demoText, setDemoText] = useState("");
  const demoWatchdog = useRef<number | null>(null);
  const modelStateRef = useRef(model.state);
  modelStateRef.current = model.state;
  const transcriptText = useRef<string | null>(null);
  const responseText = useRef("");
  const transcriptionPending = useRef(false);
  const transcriptionTimeout = useRef<number | null>(null);
  const idleReturn = useRef<number | null>(null);

  const cancelIdleReturn = useCallback(() => {
    if (idleReturn.current !== null) {
      window.clearTimeout(idleReturn.current);
      idleReturn.current = null;
    }
  }, []);

  /**
   * A finished reply is shown for a moment and then the pill goes back to
   * Ready. Without this it stayed on "Done" (or the last error) until the next
   * recording, which made the island look stuck.
   */
  const scheduleIdleReturn = useCallback(() => {
    cancelIdleReturn();
    idleReturn.current = window.setTimeout(() => {
      idleReturn.current = null;
      transcriptText.current = null;
      responseText.current = "";
      setModel(defaultViewModel("idle"));
    }, RESPONSE_DWELL_MS);
  }, [cancelIdleReturn]);
  const preview = isPreviewEnabled(import.meta.env);
  const nativeSessionBridgeAvailable = isTauri();

  useEffect(() => cancelIdleReturn, [cancelIdleReturn]);

  // Ctrl+D opens demo mode only from idle, and always closes it. Escape closes too.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && demoMode) {
        event.preventDefault();
        setDemoMode(false);
        return;
      }
      if (event.ctrlKey && event.key.toLowerCase() === "d") {
        event.preventDefault();
        setDemoMode((prev) => (prev ? false : model.state === "idle"));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [demoMode, model.state]);

  useEffect(() => {
    if (!isTauri()) {
      return;
    }

    // In demo mode the window is sized by `set_demo_layout`, so the pill's own
    // geometry must not shrink it back while a demo command is running.
    if (demoMode) {
      return;
    }

    const { width, height } = islandWindowSize(model.state, preview);
    void getCurrentWindow().setSize(new LogicalSize(width, height)).catch(() => undefined);
  }, [model.state, preview, demoMode]);

  useEffect(() => {
    if (!isTauri() || preview) {
      return;
    }

    void setDemoLayout(demoMode)
      .then(() => {
        if (demoMode) return;
        // `set_demo_layout(false)` shrinks to the idle pill. Re-apply the size
        // for the state that is actually showing so a completed answer is not
        // rendered into a 120x36 window.
        const { width, height } = islandWindowSize(modelStateRef.current, preview);
        void getCurrentWindow()
          .setSize(new LogicalSize(width, height))
          .catch(() => undefined);
      })
      .catch(() => undefined);
  }, [demoMode, preview]);

  useEffect(() => {
    if (model.state !== "thinking" && demoWatchdog.current !== null) {
      window.clearTimeout(demoWatchdog.current);
      demoWatchdog.current = null;
    }
  }, [model.state]);

  useEffect(
    () => () => {
      if (demoWatchdog.current !== null) {
        window.clearTimeout(demoWatchdog.current);
      }
    },
    [],
  );

  // A "which app?" card is answerable for as long as the native side keeps the
  // prompt. Close it here too, instead of leaving a dead card on screen.
  useEffect(() => {
    if (!pendingDisambiguation) {
      return;
    }
    const { sessionId, disambiguationId, expiresInMs } = pendingDisambiguation;
    const timeout = window.setTimeout(() => {
      void cancelDisambiguation(sessionId, disambiguationId).catch(() => undefined);
      setPendingDisambiguation(null);
      setModel(defaultViewModel("idle"));
    }, Math.max(expiresInMs, 1_000));
    return () => window.clearTimeout(timeout);
  }, [pendingDisambiguation]);

  useEffect(() => {
    let disposed = false;
    let unsubscribe: () => void = () => undefined;

    void (async () => {
      const status = await getSessionStatus();
      if (disposed) {
        return;
      }
      if (status) {
        setModel(sessionStatusToViewModel(status));
      }

      unsubscribe = await subscribeToSessionStatus((nextStatus) => {
        if (!disposed) {
          if (nextStatus.phase === "arming") {
            cancelIdleReturn();
            transcriptText.current = null;
            responseText.current = "";
            transcriptionPending.current = false;
            setPrivacyNote(null);
            if (transcriptionTimeout.current !== null) {
              window.clearTimeout(transcriptionTimeout.current);
              transcriptionTimeout.current = null;
            }
          }

          if (nextStatus.phase === "stopping") {
            cancelIdleReturn();
            transcriptionPending.current = true;
            if (transcriptionTimeout.current !== null) {
              window.clearTimeout(transcriptionTimeout.current);
            }
            transcriptionTimeout.current = window.setTimeout(() => {
              if (transcriptionPending.current) {
                transcriptionPending.current = false;
                setModel(
                  defaultViewModel("error", "Speech recognition timed out. Please try again."),
                );
              }
            }, 60_000);
            setModel(sessionStatusToViewModel(nextStatus));
            return;
          }

          if (nextStatus.phase === "idle") {
            if (nextStatus.severity !== "none") {
              transcriptionPending.current = false;
              if (transcriptionTimeout.current !== null) {
                window.clearTimeout(transcriptionTimeout.current);
                transcriptionTimeout.current = null;
              }
              setModel(sessionStatusToViewModel(nextStatus));
            } else if (transcriptText.current) {
              setModel(defaultViewModel("responding", transcriptText.current));
            } else if (transcriptionPending.current) {
              setModel(defaultViewModel("transcribing", "Transcribing…"));
            } else {
              setModel(sessionStatusToViewModel(nextStatus));
            }
            return;
          }

          setModel(sessionStatusToViewModel(nextStatus));
        }
      });

      if (disposed) {
        unsubscribe();
      }
    })().catch(() => undefined);

    return () => {
      disposed = true;
      unsubscribe();
      if (transcriptionTimeout.current !== null) {
        window.clearTimeout(transcriptionTimeout.current);
      }
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unsubscribe: () => void = () => undefined;

    void subscribeToAgent((event) => {
      if (disposed) {
        return;
      }
      switch (event.kind) {
        case "thinking":
          cancelIdleReturn();
          responseText.current = "";
          setPendingApproval(null);
          setModel(defaultViewModel("thinking"));
          break;
        case "classified":
          break;
        case "acting":
          cancelIdleReturn();
          setModel(defaultViewModel("acting", "On it…"));
          break;
        case "toolResult":
          setPendingApproval(null);
          setPendingDisambiguation(null);
          setModel(defaultViewModel("responding", event.display));
          scheduleIdleReturn();
          break;
        case "approvalPending":
          cancelIdleReturn();
          setPendingApproval({
            sessionId: event.sessionId,
            approvalId: event.approvalId,
            summary: event.summary,
          });
          setModel(defaultViewModel("acting", "Can I do that?", event.summary));
          break;
        case "appDisambiguation":
          setPendingDisambiguation({
            sessionId: event.sessionId,
            disambiguationId: event.disambiguationId,
            query: event.query,
            candidates: event.candidates,
            expiresInMs: event.expiresInMs,
          });
          cancelIdleReturn();
          setModel(defaultViewModel("acting", `Which ${event.query}?`, "Tap or say the number"));
          break;
        case "responseDelta":
          responseText.current += event.text;
          setModel(defaultViewModel("responding", responseText.current));
          break;
        case "responseComplete":
          setPendingApproval(null);
          setPendingDisambiguation(null);
          responseText.current = event.text;
          setModel(defaultViewModel("responding", event.text));
          scheduleIdleReturn();
          break;
        case "clarify":
          setPendingApproval(null);
          setPendingDisambiguation(null);
          setModel(defaultViewModel("responding", event.message));
          scheduleIdleReturn();
          break;
        case "privacyMasked":
          setPrivacyNote(
            `${event.redactions} personal ${event.redactions === 1 ? "detail" : "details"} masked before sending to the LLM.`,
          );
          break;
        case "error":
          setPendingApproval(null);
          setPendingDisambiguation(null);
          setModel(defaultViewModel("error", event.message));
          scheduleIdleReturn();
          break;
        case "cancelled":
          cancelIdleReturn();
          setPendingApproval(null);
          setPendingDisambiguation(null);
          responseText.current = "";
          setModel(defaultViewModel("idle"));
          break;
        case "timerFinished":
          setModel(
            defaultViewModel(
              "responding",
              event.label ? `Timer finished: ${event.label}` : "Timer finished.",
            ),
          );
          scheduleIdleReturn();
          break;
      }
    })
      .then((nextUnsubscribe) => {
        if (disposed) {
          nextUnsubscribe();
          return;
        }
        unsubscribe = nextUnsubscribe;
      })
      .catch(() => undefined);

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unsubscribe: () => void = () => undefined;

    void subscribeToTranscript((event) => {
      if (disposed) {
        return;
      }

      switch (event.kind) {
        case "partial":
          cancelIdleReturn();
          transcriptText.current = event.text;
          setModel(defaultViewModel("transcribing", event.text));
          break;
        case "final":
          cancelIdleReturn();
          transcriptionPending.current = false;
          if (transcriptionTimeout.current !== null) {
            window.clearTimeout(transcriptionTimeout.current);
            transcriptionTimeout.current = null;
          }
          transcriptText.current = event.text;
          setModel(defaultViewModel("responding", event.text));
          break;
        case "failed":
          transcriptionPending.current = false;
          if (transcriptionTimeout.current !== null) {
            window.clearTimeout(transcriptionTimeout.current);
            transcriptionTimeout.current = null;
          }
          transcriptText.current = null;
          setModel(defaultViewModel("error", event.message));
          scheduleIdleReturn();
          break;
      }
    })
      .then((nextUnsubscribe) => {
        if (disposed) {
          nextUnsubscribe();
          return;
        }
        unsubscribe = nextUnsubscribe;
      })
      .catch(() => undefined);

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unsubscribe: () => void = () => undefined;

    void subscribeToAudioLevel((event: AudioLevelEvent) => {
      if (disposed) return;
      // Peak with a fast decay: the wave jumps with the speaker's voice and
      // settles between syllables instead of flickering.
      setAudioLevel((previous) => {
        const next = Math.max(event.level, previous * 0.78);
        return next < 2 ? 0 : next;
      });
    })
      .then((nextUnsubscribe) => {
        if (disposed) {
          nextUnsubscribe();
          return;
        }
        unsubscribe = nextUnsubscribe;
      })
      .catch(() => undefined);

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, []);

  useEffect(() => {
    if (!diagnosticsOpen) {
      return;
    }

    let disposed = false;
    setDiagnosticsError(null);
    void (async () => {
      try {
        const [report, budgetReport] = await Promise.all([
          getDiagnostics(),
          getBudgetStatus(),
        ]);
        if (disposed) {
          return;
        }
        if (report) {
          const mergedDiagnostics: DiagnosticReport = {
            ...report,
            budget_status: (budgetReport?.budget_status as Record<string, BudgetStatus>) || {},
            router_hit_rate: budgetReport?.router_hit_rate ?? 0,
            min_router_hit_rate: budgetReport?.min_router_hit_rate ?? 60,
          };
          setDiagnostics(mergedDiagnostics);
        } else {
          setDiagnosticsError("Diagnostics unavailable — the native side returned no report.");
        }
      } catch (error) {
        if (!disposed) {
          setDiagnosticsError(`Diagnostics failed: ${String(error)}`);
        }
      }
    })();

    return () => {
      disposed = true;
    };
  }, [diagnosticsOpen]);

  const handleDemoSubmit = (transcript: string) => {
    if (!transcript) return;
    setPrivacyNote(null);
    setPendingApproval(null);

    if (!nativeSessionBridgeAvailable) {
      setModel(
        defaultViewModel("error", "Demo commands run in the desktop app. Open Island and try again."),
      );
      return;
    }

    setModel(defaultViewModel("thinking"));
    if (demoWatchdog.current !== null) {
      window.clearTimeout(demoWatchdog.current);
    }
    demoWatchdog.current = window.setTimeout(() => {
      demoWatchdog.current = null;
      setModel(defaultViewModel("error", "The demo command timed out. Check the pill and try again."));
      scheduleIdleReturn();
    }, 20_000);

    void demoTranscript(Date.now(), transcript).catch((error) => {
      if (demoWatchdog.current !== null) {
        window.clearTimeout(demoWatchdog.current);
        demoWatchdog.current = null;
      }
      setModel(defaultViewModel("error", `The demo command could not run: ${String(error)}`));
    });
  };

  const toggleVoiceInput = (listening: boolean) => {
    if (!nativeSessionBridgeAvailable) return;
    const action = listening ? startVoiceInput : stopVoiceInput;
    void action().catch(() => {
      setModel(
        defaultViewModel(
          "error",
          listening
            ? "Voice input could not start. Try Ctrl+Space."
            : "Voice input could not stop. Try Ctrl+Space.",
        ),
      );
    });
  };

  const answerApproval = (approve: boolean) => {
    const approval = pendingApproval;
    if (!approval) return;
    setPendingApproval(null);
    setModel(defaultViewModel("acting", approve ? "On it…" : "Okay."));
    void respondToApproval(approval.sessionId, approval.approvalId, approve).catch(() => undefined);
  };

  const dismissCard = () => {
    setPendingApproval(null);
    setPendingDisambiguation(null);
    setPrivacyNote(null);
    setModel(defaultViewModel("idle"));
  };

  const answerDisambiguation = (index: number | null) => {
    const disambiguation = pendingDisambiguation;
    if (!disambiguation) return;
    setPendingDisambiguation(null);
    if (index === null) {
      setModel(defaultViewModel("acting", "Okay."));
      void cancelDisambiguation(disambiguation.sessionId, disambiguation.disambiguationId).catch(() => undefined);
    } else {
      setModel(defaultViewModel("acting", "On it…"));
      void selectApp(disambiguation.sessionId, disambiguation.disambiguationId, index).catch(() => undefined);
    }
  };

  return (
    <main
      className={`island-app${preview ? " island-app--preview" : ""}${demoMode ? " island-app--demo" : ""}`}
      aria-label="Island"
    >
      {demoMode && (
        <DemoPanel
          demoText={demoText}
          setDemoText={setDemoText}
          onSubmit={handleDemoSubmit}
          onClose={() => setDemoMode(false)}
          diagnostics={diagnostics}
          diagnosticsOpen={diagnosticsOpen}
          diagnosticsError={diagnosticsError}
          setDiagnosticsOpen={setDiagnosticsOpen}
        />
      )}
      <Island
        model={model}
        audioLevel={audioLevel}
        privacyNote={privacyNote}
        approval={
          pendingApproval
            ? {
                summary: pendingApproval.summary,
                onApprove: () => answerApproval(true),
                onReject: () => answerApproval(false),
              }
            : null
        }
        disambiguation={
          pendingDisambiguation
            ? {
                query: pendingDisambiguation.query,
                candidates: pendingDisambiguation.candidates.map((c) => ({
                  name: c.name,
                  source: c.source,
                })),
                onSelect: (index) => answerDisambiguation(index),
                onCancel: () => answerDisambiguation(null),
              }
            : null
        }
        onVoiceOrbToggle={nativeSessionBridgeAvailable ? toggleVoiceInput : undefined}
        onDismiss={dismissCard}
      />
      {preview && DevelopmentStatePreview ? (
        <Suspense fallback={null}>
          <DevelopmentStatePreview selectedState={model.state} onSelect={setModel} />
        </Suspense>
      ) : null}
    </main>
  );
}
