import { useEffect, useRef, useState, type ReactNode } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { demoTranscript } from "../../platform/sessionEvents";
import {
  GNANI_KEY_URL,
  LLM_KEY_URL,
  getMicrophoneStatus,
  saveSettings,
  testConnection,
  type ConnectionTestResult,
  type MicrophoneStatus,
  type SettingsView,
} from "../../platform/settingsEvents";
import { SecretField, StatusMessage, TextField, Toggle } from "./controls";
import { describeError } from "./errors";
import { endpointError } from "./validation";

type TestTarget = "gnani" | "llm";

interface OnboardingProps {
  initial: SettingsView;
  step: number;
  onStepChange: (step: number) => void;
  onSaved: (settings: SettingsView) => void;
  onComplete: () => void;
  onSkip: () => void;
}

export function Onboarding({
  initial,
  step,
  onStepChange,
  onSaved,
  onComplete,
  onSkip,
}: OnboardingProps) {
  const [gnaniEndpoint, setGnaniEndpoint] = useState(initial.gnaniEndpoint);
  const [llmEndpoint, setLlmEndpoint] = useState(initial.llmEndpoint);
  const [llmModel, setLlmModel] = useState(initial.llmModel);
  const [cloudEnabled, setCloudEnabled] = useState(initial.cloudEnabled);
  const [gnaniKey, setGnaniKey] = useState("");
  const [llmKey, setLlmKey] = useState("");
  const [gnaniKeySet, setGnaniKeySet] = useState(initial.gnaniKeySet);
  const [llmKeySet, setLlmKeySet] = useState(initial.llmKeySet);
  const [keyError, setKeyError] = useState<string | null>(null);
  const [endpointErrors, setEndpointErrors] = useState<{
    gnani: string | null;
    llm: string | null;
  }>({ gnani: null, llm: null });
  const gnaniKeyRef = useRef<HTMLInputElement>(null);
  const gnaniEndpointRef = useRef<HTMLInputElement>(null);
  const llmEndpointRef = useRef<HTMLInputElement>(null);
  const [microphone, setMicrophone] = useState<MicrophoneStatus | null>(null);
  const [checkingMicrophone, setCheckingMicrophone] = useState(false);
  const [testing, setTesting] = useState<TestTarget | null>(null);
  const [tests, setTests] = useState<Partial<Record<TestTarget, ConnectionTestResult>>>({});
  const [runStatus, setRunStatus] = useState<{
    tone: "ok" | "neutral" | "error";
    text: string;
  } | null>(null);
  const [running, setRunning] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const checkMicrophone = async () => {
    setCheckingMicrophone(true);
    try {
      setMicrophone(await getMicrophoneStatus());
    } catch (microphoneError) {
      setMicrophone({
        available: false,
        device: null,
        message: describeError(microphoneError),
      });
    } finally {
      setCheckingMicrophone(false);
    }
  };

  useEffect(() => {
    void checkMicrophone();
  }, []);

  const handleKeysContinue = async () => {
    const gnaniEndpointIssue = endpointError(gnaniEndpoint, "Gnani endpoint");
    const llmEndpointIssue = endpointError(llmEndpoint, "LLM endpoint");
    setEndpointErrors({ gnani: gnaniEndpointIssue, llm: llmEndpointIssue });

    if (!gnaniKey.trim() && !gnaniKeySet) {
      setKeyError("Enter your Gnani API key to continue. Voice needs it to transcribe.");
      gnaniKeyRef.current?.focus();
      return;
    }

    if (gnaniEndpointIssue || llmEndpointIssue) {
      (gnaniEndpointIssue ? gnaniEndpointRef : llmEndpointRef).current?.focus();
      return;
    }

    setSaving(true);
    setError(null);
    setKeyError(null);
    try {
      const next = await saveSettings({
        gnaniEndpoint,
        llmEndpoint,
        llmModel,
        cloudEnabled,
        gnaniApiKey: gnaniKey.trim() || undefined,
        llmApiKey: llmKey.trim() || undefined,
        onboardingComplete: false,
      });
      onSaved(next);
      setGnaniKey("");
      setLlmKey("");
      setGnaniKeySet(next.gnaniKeySet);
      setLlmKeySet(next.llmKeySet);
      onStepChange(step + 1);
    } catch (saveError) {
      setError(describeError(saveError));
    } finally {
      setSaving(false);
    }
  };

  const handleFinish = async () => {
    setSaving(true);
    setError(null);
    try {
      const next = await saveSettings({
        gnaniEndpoint,
        llmEndpoint,
        llmModel,
        cloudEnabled,
        onboardingComplete: true,
      });
      onSaved(next);
      onComplete();
    } catch (saveError) {
      setError(describeError(saveError));
    } finally {
      setSaving(false);
    }
  };

  const handleSkip = async () => {
    setSaving(true);
    setError(null);
    try {
      const next = await saveSettings({
        gnaniEndpoint,
        llmEndpoint,
        llmModel,
        cloudEnabled,
        onboardingComplete: true,
      });
      onSaved(next);
      onSkip();
    } catch (saveError) {
      setError(describeError(saveError));
    } finally {
      setSaving(false);
    }
  };

  const removeSavedKey = async (target: TestTarget) => {
    setSaving(true);
    setError(null);
    try {
      const next = await saveSettings({
        gnaniEndpoint,
        llmEndpoint,
        llmModel,
        cloudEnabled,
        clearGnaniKey: target === "gnani",
        clearLlmKey: target === "llm",
      });
      onSaved(next);
      if (target === "gnani") {
        setGnaniKey("");
        setGnaniKeySet(false);
      } else {
        setLlmKey("");
        setLlmKeySet(false);
      }
    } catch (removeError) {
      setError(describeError(removeError));
    } finally {
      setSaving(false);
    }
  };

  const runTest = async (target: TestTarget) => {
    setTesting(target);
    setTests((current) => ({ ...current, [target]: undefined }));
    try {
      const result = await testConnection(
        target === "gnani"
          ? { target, apiKey: gnaniKey.trim() || undefined, endpoint: gnaniEndpoint }
          : {
              target,
              apiKey: llmKey.trim() || undefined,
              endpoint: llmEndpoint,
              model: llmModel,
            },
      );
      setTests((current) => ({ ...current, [target]: result }));
    } catch (testError) {
      setTests((current) => ({
        ...current,
        [target]: { ok: false, message: describeError(testError) },
      }));
    } finally {
      setTesting(null);
    }
  };

  const tryCommand = async () => {
    setRunStatus(null);
    if (!isTauri()) {
      setRunStatus({
        tone: "neutral",
        text: "Run it now works in the desktop app. Open Island and hold Ctrl+Space to try it.",
      });
      return;
    }

    setRunning(true);
    try {
      await demoTranscript(Date.now(), "Open Notepad");
      setRunStatus({
        tone: "ok",
        text: "Sent to Island. Watch the pill at the top of your screen.",
      });
    } catch (error) {
      setRunStatus({
        tone: "error",
        text: `The command could not run: ${describeError(error)}`,
      });
    } finally {
      setRunning(false);
    }
  };

  return (
    <div className="settings-page onboarding-page">
      {step === 0 ? (
        <>
          <StepHeader
            step={1}
            title="Meet Island."
            lede="A small assistant that lives at the top of your screen. Hold Ctrl+Space, say what you need, then let go."
          />
          <div className="status-card">
            <div className="status-card-heading">
              <span className="status-card-title">Microphone</span>
              <span
                className={`status-pill${
                  microphone?.desktopOnly
                    ? ""
                    : microphone
                      ? microphone.available
                        ? " is-ok"
                        : " is-error"
                      : ""
                }`}
              >
                {checkingMicrophone
                  ? "Checking…"
                  : microphone
                    ? microphone.desktopOnly
                      ? "Desktop only"
                      : microphone.available
                        ? "Ready"
                        : "Needs attention"
                    : "Not checked"}
              </span>
            </div>
            <p className="status-card-copy">
              {microphone?.message ??
                "Island will check that Windows can see an input device before setup continues."}
            </p>
            {microphone?.device ? (
              <p className="status-card-meta">Using {microphone.device}</p>
            ) : null}
            <button
              type="button"
              className="button-secondary"
              disabled={checkingMicrophone}
              onClick={() => {
                void checkMicrophone();
              }}
            >
              {checkingMicrophone ? "Checking…" : "Check again"}
            </button>
          </div>
          <p className="fine-print">
            Windows asks for microphone access the first time Island records. If you do not see a
            prompt, check Settings &gt; Privacy &amp; security &gt; Microphone.
          </p>
          <StepActions>
            <button type="button" className="button-primary" onClick={() => onStepChange(1)}>
              Continue
            </button>
          </StepActions>
          <SkipLink disabled={saving} onSkip={handleSkip} />
        </>
      ) : null}

      {step === 1 ? (
        <>
          <StepHeader
            step={2}
            title="Your keys."
            lede="Gnani turns your voice into text. Cloud answers are optional and use your own provider key."
          />
          <SecretField
            id="onboarding-gnani-key"
            label="Gnani API key"
            value={gnaniKey}
            onChange={(value) => {
              setGnaniKey(value);
              if (keyError) setKeyError(null);
            }}
            keySet={gnaniKeySet}
            inputRef={gnaniKeyRef}
            error={keyError ?? undefined}
            helpUrl={GNANI_KEY_URL}
            helpLabel="Get a Gnani key"
            hint="Required for voice. Stored in Windows Credential Manager."
            onClear={() => {
              void removeSavedKey("gnani");
            }}
          />
          <div className="field">
            <label htmlFor="onboarding-gnani-endpoint">Gnani endpoint</label>
            <input
              id="onboarding-gnani-endpoint"
              ref={gnaniEndpointRef}
              type="url"
              value={gnaniEndpoint}
              spellCheck={false}
              aria-invalid={endpointErrors.gnani ? true : undefined}
              aria-describedby={endpointErrors.gnani ? "onboarding-gnani-endpoint-error" : undefined}
              onBlur={() =>
                setEndpointErrors((current) => ({
                  ...current,
                  gnani: endpointError(gnaniEndpoint, "Gnani endpoint"),
                }))
              }
              onChange={(event) => {
                const value = event.target.value;
                setGnaniEndpoint(value);
                if (endpointErrors.gnani) {
                  setEndpointErrors((current) => ({
                    ...current,
                    gnani: endpointError(value, "Gnani endpoint"),
                  }));
                }
              }}
            />
            {endpointErrors.gnani ? (
              <p className="field-error" id="onboarding-gnani-endpoint-error">
                {endpointErrors.gnani}
              </p>
            ) : null}
            <p className="field-hint">Leave the default unless Gnani gives you another URL.</p>
          </div>

          <div className="section-rule" />

          <Toggle
            id="onboarding-cloud"
            checked={cloudEnabled}
            onChange={setCloudEnabled}
            label="Allow cloud answers"
            description="Questions, drafts and summaries use an OpenAI-compatible provider. Local commands keep working when this is off."
          />

          {cloudEnabled ? (
            <div className="cloud-fields">
              <SecretField
                id="onboarding-llm-key"
                label="LLM API key"
                value={llmKey}
                onChange={setLlmKey}
                keySet={llmKeySet}
                helpUrl={LLM_KEY_URL}
                helpLabel="Get a Groq key"
                hint="Optional. You can add this later in Settings."
                onClear={() => {
                  void removeSavedKey("llm");
                }}
              />
              <TextField
                id="onboarding-llm-endpoint"
                label="LLM endpoint"
                value={llmEndpoint}
                onChange={(value) => {
                  setLlmEndpoint(value);
                  if (endpointErrors.llm) {
                    setEndpointErrors((current) => ({
                      ...current,
                      llm: endpointError(value, "LLM endpoint"),
                    }));
                  }
                }}
                onBlur={() =>
                  setEndpointErrors((current) => ({
                    ...current,
                    llm: endpointError(llmEndpoint, "LLM endpoint"),
                  }))
                }
                error={endpointErrors.llm ?? undefined}
                inputRef={llmEndpointRef}
                type="url"
                hint="The default is Groq's OpenAI-compatible endpoint."
              />
              <TextField
                id="onboarding-llm-model"
                label="Model"
                value={llmModel}
                onChange={setLlmModel}
                hint="The model name exactly as the provider lists it."
              />
            </div>
          ) : (
            <p className="fine-print">
              Cloud is off. Island will still open apps, take notes and set timers. You can add a
              provider key later in Settings.
            </p>
          )}

          {error ? <StatusMessage tone="error">{error}</StatusMessage> : null}
          <StepActions>
            <button
              type="button"
              className="button-secondary"
              onClick={() => onStepChange(0)}
              disabled={saving}
            >
              Back
            </button>
            <button
              type="button"
              className="button-primary"
              onClick={() => {
                void handleKeysContinue();
              }}
              disabled={saving}
            >
              {saving ? "Saving…" : "Continue"}
            </button>
          </StepActions>
          <SkipLink disabled={saving} onSkip={handleSkip} />
        </>
      ) : null}

      {step === 2 ? (
        <>
          <StepHeader
            step={3}
            title="Make sure it works."
            lede="Two quick checks. Nothing is recorded, and neither test uses the microphone."
          />
          <div className="test-stack">
            <div className="test-row">
              <div className="test-copy-block">
                <p className="test-title">Voice</p>
                <p className="test-copy">
                  Sends one second of silence to confirm Gnani accepts the endpoint and key.
                </p>
                {tests.gnani ? (
                  <StatusMessage
                    tone={tests.gnani.desktopOnly ? "neutral" : tests.gnani.ok ? "ok" : "error"}
                  >
                    {tests.gnani.message}
                  </StatusMessage>
                ) : null}
              </div>
              <button
                type="button"
                className="button-secondary"
                disabled={testing !== null}
                onClick={() => {
                  void runTest("gnani");
                }}
              >
                {testing === "gnani" ? "Testing…" : "Test voice"}
              </button>
            </div>
            <div className="test-row">
              <div className="test-copy-block">
                <p className="test-title">Cloud answers</p>
                <p className="test-copy">
                  Sends a tiny prompt to confirm the endpoint, model and key.
                </p>
                {tests.llm ? (
                  <StatusMessage
                    tone={tests.llm.desktopOnly ? "neutral" : tests.llm.ok ? "ok" : "error"}
                  >
                    {tests.llm.message}
                  </StatusMessage>
                ) : null}
              </div>
              <button
                type="button"
                className="button-secondary"
                disabled={testing !== null}
                onClick={() => {
                  void runTest("llm");
                }}
              >
                {testing === "llm" ? "Testing…" : "Test cloud"}
              </button>
            </div>
          </div>
          <p className="fine-print">
            A failed check is not a dead end. You can continue and change any key later from the tray
            menu.
          </p>
          {error ? <StatusMessage tone="error">{error}</StatusMessage> : null}
          <StepActions>
            <button type="button" className="button-secondary" onClick={() => onStepChange(1)}>
              Back
            </button>
            <button type="button" className="button-primary" onClick={() => onStepChange(3)}>
              Continue
            </button>
          </StepActions>
        </>
      ) : null}

      {step === 3 ? (
        <>
          <StepHeader
            step={4}
            title="Try your first command."
            lede="Hold the hotkey, speak, then let go. Island will show what it heard and what it did."
          />
          <div className="command-card">
            <div>
              <p className="command-label">Hold</p>
              <div className="command-keys" aria-label="Ctrl plus Space">
                <kbd>Ctrl</kbd>
                <span className="command-plus" aria-hidden="true">
                  +
                </span>
                <kbd>Space</kbd>
              </div>
              <p className="command-say">
                then say <strong>“Open Notepad”</strong>
              </p>
            </div>
            <button
              type="button"
              className="button-secondary"
              disabled={running}
              onClick={() => {
                void tryCommand();
              }}
            >
              {running ? "Sending…" : "Run it now"}
            </button>
          </div>
          {runStatus ? (
            <StatusMessage tone={runStatus.tone}>{runStatus.text}</StatusMessage>
          ) : null}

          <div className="disclosure-card">
            <p className="disclosure">OCR pixels stay local; text is masked before any cloud call.</p>
            <ul className="privacy-list">
              <li>
                Screen text is read with Windows OCR on this PC. The screenshot never leaves the
                device.
              </li>
              <li>
                Before an LLM request, emails, phone numbers and card-like numbers become
                placeholders.
              </li>
              <li>Audio recordings go only to Gnani for transcription.</li>
              <li>API keys are stored in Windows Credential Manager, never in a config file.</li>
            </ul>
          </div>

          {error ? <StatusMessage tone="error">{error}</StatusMessage> : null}
          <StepActions>
            <button
              type="button"
              className="button-secondary"
              onClick={() => onStepChange(2)}
              disabled={saving}
            >
              Back
            </button>
            <button
              type="button"
              className="button-primary"
              onClick={() => {
                void handleFinish();
              }}
              disabled={saving}
            >
              {saving ? "Finishing…" : "Finish setup"}
            </button>
          </StepActions>
        </>
      ) : null}
    </div>
  );
}

function StepHeader({
  step,
  title,
  lede,
}: {
  step: number;
  title: string;
  lede: string;
}) {
  return (
    <header className="page-header onboarding-header">
      <p className="step-count">Step {step} of 4</p>
      <h1>{title}</h1>
      <p className="lede">{lede}</p>
    </header>
  );
}

function StepActions({ children }: { children: ReactNode }) {
  return <div className="step-actions">{children}</div>;
}

function SkipLink({ disabled, onSkip }: { disabled: boolean; onSkip: () => void }) {
  return (
    <div className="skip-row">
      <button
        type="button"
        className="link-button link-button--quiet"
        disabled={disabled}
        onClick={() => {
          void onSkip();
        }}
      >
        Skip setup for now
      </button>
    </div>
  );
}
