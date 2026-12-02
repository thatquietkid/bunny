import { useState } from "react";
import type { IslandViewModel } from "./model";
import { statePresentation } from "./model";
import { VoiceOrb } from "../voice-orb/VoiceOrb";
import "./Island.css";

interface IslandProps {
  model: IslandViewModel;
  audioLevel?: number;
  privacyNote?: string | null;
  approval?: ApprovalPrompt | null;
  disambiguation?: DisambiguationPrompt | null;
  onVoiceOrbToggle?: (listening: boolean) => void;
  onDismiss?: () => void;
}

export interface ApprovalPrompt {
  summary: string;
  onApprove: () => void;
  onReject: () => void;
}

export interface DisambiguationPrompt {
  query: string;
  candidates: { name: string; source: string }[];
  onSelect: (index: number) => void;
  onCancel: () => void;
}

function Waveform({ level }: { level: number }) {
  // Convert 0-255 level to 0-1 and scale bar heights
  const normalized = Math.min(level / 255, 1);
  const baseHeights = [6, 13, 17, 13, 6]; // min heights
  const maxHeights = [12, 22, 28, 22, 12]; // max heights
  // The middle bars react more, like a real level meter.
  const response = [0.62, 0.84, 1, 0.84, 0.62];

  return (
    <span className="island__waveform" aria-label="Audio level is active">
      {baseHeights.map((baseHeight, i) => {
        const maxHeight = maxHeights[i];
        const amount = Math.min(1, normalized * (0.4 + response[i] * 0.8));
        const height = baseHeight + (maxHeight - baseHeight) * amount;
        return (
          <span
            key={i}
            className="island__wave-bar"
            style={{
              animationDelay: `${i * 80}ms`,
              height: `${height}px`,
            }}
          />
        );
      })}
    </span>
  );
}

export function Island({ model, audioLevel = 0, privacyNote = null, approval = null, disambiguation = null, onVoiceOrbToggle, onDismiss }: IslandProps) {
  const presentation = statePresentation(model);
  const expanded = model.state !== "idle";
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const answerText = presentation.primaryText?.trim() ?? "";

  const copyAnswer = async () => {
    if (!answerText) return;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(answerText);
      } else {
        // WebView2 may not expose the async clipboard API on every origin.
        const area = document.createElement("textarea");
        area.value = answerText;
        area.setAttribute("readonly", "");
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.appendChild(area);
        area.select();
        const copied = document.execCommand("copy");
        area.remove();
        if (!copied) throw new Error("Clipboard unavailable");
      }
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
    window.setTimeout(() => setCopyState("idle"), 1800);
  };

  return (
    <section
      className={`island ${expanded ? "island--expanded" : "island--idle"}`}
      data-testid="island"
      data-state={model.state}
      data-accent={presentation.accent}
      aria-label={presentation.ariaLabel}
    >
      <p className="island__live" role="status" aria-live="polite" aria-label={presentation.ariaLabel}>
        {presentation.ariaLabel}
      </p>
      <div className="island__drag-handle" data-tauri-drag-region="" />
      <div className="island__voice-orb-control">
        <VoiceOrb
          active={model.state === "listening"}
          audioLevel={audioLevel}
          disabled={!onVoiceOrbToggle}
          onToggle={(listening) => onVoiceOrbToggle?.(listening)}
        />
      </div>

      {expanded ? (
        <div className="island__content">
          <div className="island__status-line">
            <span className="island__state-name">{presentation.statusLabel}</span>
            {model.state === "listening" ? <Waveform level={audioLevel} /> : null}
            {answerText || onDismiss ? (
              <span className="island__card-actions">
                {answerText ? (
                  <button
                    type="button"
                    className="island__card-action"
                    aria-label="Copy answer"
                    onClick={() => {
                      void copyAnswer();
                    }}
                  >
                    {copyState === "copied"
                      ? "Copied"
                      : copyState === "failed"
                        ? "Copy failed"
                        : "Copy"}
                  </button>
                ) : null}
                {onDismiss ? (
                  <button
                    type="button"
                    className="island__card-action"
                    aria-label="Dismiss answer"
                    onClick={onDismiss}
                  >
                    Dismiss
                  </button>
                ) : null}
              </span>
            ) : null}
          </div>
          {presentation.primaryText ? (
            <p className="island__primary-text" data-testid="island-primary-text">
              {presentation.primaryText}
            </p>
          ) : null}
          {presentation.secondaryText ? (
            <p className="island__secondary-text">{presentation.secondaryText}</p>
          ) : null}
          {privacyNote ? (
            <p className="island__privacy-note" data-testid="island-privacy-note">
              {privacyNote}
            </p>
          ) : null}
          {approval ? (
            <div className="island__approval" role="group" aria-label="Approve this action">
              <button
                type="button"
                className="island__approval-button island__approval-button--primary"
                onClick={approval.onApprove}
              >
                Do it
              </button>
              <button
                type="button"
                className="island__approval-button"
                onClick={approval.onReject}
              >
                No
              </button>
            </div>
          ) : null}
          {disambiguation ? (
            <div className="island__disambiguation" role="group" aria-label={`Choose which ${disambiguation.query}`}>
              <p className="island__disambiguation-prompt">Which <strong>{disambiguation.query}</strong>?</p>
              <div className="island__disambiguation-chips">
                {disambiguation.candidates.map((candidate, index) => (
                  <button
                    key={index}
                    type="button"
                    className="island__disambiguation-chip"
                    onClick={() => disambiguation.onSelect(index)}
                  >
                    <span className="island__disambiguation-number">{index + 1}</span>
                    <span className="island__disambiguation-name">{candidate.name}</span>
                    <span className="island__disambiguation-source">{candidate.source}</span>
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="island__approval-button"
                onClick={disambiguation.onCancel}
              >
                Cancel
              </button>
            </div>
          ) : null}
          {model.state === "thinking" ? <span className="island__thinking-indicator" aria-hidden="true" /> : null}
        </div>
      ) : null}
    </section>
  );
}
