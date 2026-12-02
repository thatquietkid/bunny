import { useEffect, useRef, useState } from "react";
import {
  GNANI_KEY_URL,
  LLM_KEY_URL,
  saveSettings,
  setAutostart,
  testConnection,
  type ConnectionTestResult,
  type SettingsView,
} from "../../platform/settingsEvents";
import { SecretField, StatusMessage, TextField, Toggle } from "./controls";
import { describeError } from "./errors";
import { endpointError } from "./validation";

type TestTarget = "gnani" | "llm";

export function SettingsPanel({
  settings,
  onSaved,
}: {
  settings: SettingsView;
  onSaved: (next: SettingsView) => void;
}) {
  const [gnaniEndpoint, setGnaniEndpoint] = useState(settings.gnaniEndpoint);
  const [llmEndpoint, setLlmEndpoint] = useState(settings.llmEndpoint);
  const [llmModel, setLlmModel] = useState(settings.llmModel);
  const [cloudEnabled, setCloudEnabled] = useState(settings.cloudEnabled);
  const [autostartEnabled, setAutostartEnabled] = useState(settings.autostartEnabled);
  const [gnaniKey, setGnaniKey] = useState("");
  const [llmKey, setLlmKey] = useState("");
  const [gnaniKeySet, setGnaniKeySet] = useState(settings.gnaniKeySet);
  const [llmKeySet, setLlmKeySet] = useState(settings.llmKeySet);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [testing, setTesting] = useState<TestTarget | null>(null);
  const [tests, setTests] = useState<Partial<Record<TestTarget, ConnectionTestResult>>>({});
  const [endpointErrors, setEndpointErrors] = useState<{ gnani: string | null; llm: string | null }>({
    gnani: null,
    llm: null,
  });
  const gnaniEndpointRef = useRef<HTMLInputElement>(null);
  const llmEndpointRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setGnaniEndpoint(settings.gnaniEndpoint);
    setLlmEndpoint(settings.llmEndpoint);
    setLlmModel(settings.llmModel);
    setCloudEnabled(settings.cloudEnabled);
    setAutostartEnabled(settings.autostartEnabled);
    setGnaniKeySet(settings.gnaniKeySet);
    setLlmKeySet(settings.llmKeySet);
  }, [settings]);

  const handleSave = async (extra: { clearGnaniKey?: boolean; clearLlmKey?: boolean } = {}) => {
    const gnaniEndpointIssue = endpointError(gnaniEndpoint, "Gnani endpoint");
    const llmEndpointIssue = endpointError(llmEndpoint, "LLM endpoint");
    setEndpointErrors({ gnani: gnaniEndpointIssue, llm: llmEndpointIssue });
    if (gnaniEndpointIssue || llmEndpointIssue) {
      (gnaniEndpointIssue ? gnaniEndpointRef : llmEndpointRef).current?.focus();
      return;
    }

    setSaving(true);
    setError(null);
    setSaved(false);
    const autostartChanged = autostartEnabled !== settings.autostartEnabled;
    try {
      if (autostartChanged) {
        try {
          await setAutostart(autostartEnabled);
        } catch (startupError) {
          setAutostartEnabled(settings.autostartEnabled);
          setError(`Windows startup could not be updated: ${describeError(startupError)}`);
          return;
        }
      }

      const next = await saveSettings({
        gnaniEndpoint,
        llmEndpoint,
        llmModel,
        cloudEnabled,
        autostartEnabled,
        gnaniApiKey: extra.clearGnaniKey ? undefined : gnaniKey.trim() || undefined,
        llmApiKey: extra.clearLlmKey ? undefined : llmKey.trim() || undefined,
        clearGnaniKey: extra.clearGnaniKey,
        clearLlmKey: extra.clearLlmKey,
      });
      onSaved(next);
      if (!extra.clearGnaniKey) setGnaniKey("");
      if (!extra.clearLlmKey) setLlmKey("");
      setSaved(true);
    } catch (saveError) {
      setError(describeError(saveError));
    } finally {
      setSaving(false);
    }
  };

  const clearKey = async (target: TestTarget) => {
    setSaving(true);
    setError(null);
    setSaved(false);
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
      if (target === "gnani") setGnaniKeySet(false);
      if (target === "llm") setLlmKeySet(false);
      setSaved(true);
    } catch (clearError) {
      setError(describeError(clearError));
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
          ? {
              target,
              apiKey: gnaniKey.trim() || undefined,
              endpoint: gnaniEndpoint,
            }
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

  return (
    <div className="settings-page">
      <header className="page-header">
        <h1>Settings</h1>
        <p className="lede">
          Voice, answers and privacy. Your keys stay in Windows Credential Manager and are never
          written to a config file.
        </p>
      </header>

      <section className="settings-section" id="voice" aria-labelledby="voice-title">
        <h2 id="voice-title">Voice</h2>
        <p className="section-copy">
          Island sends short recordings to Gnani for transcription. App launching, notes and timers
          still run locally without it.
        </p>
        <TextField
          id="gnani-endpoint"
          label="Gnani endpoint"
          value={gnaniEndpoint}
          onChange={(value) => {
            setGnaniEndpoint(value);
            if (endpointErrors.gnani) {
              setEndpointErrors((current) => ({
                ...current,
                gnani: endpointError(value, "Gnani endpoint"),
              }));
            }
          }}
          onBlur={() =>
            setEndpointErrors((current) => ({
              ...current,
              gnani: endpointError(gnaniEndpoint, "Gnani endpoint"),
            }))
          }
          error={endpointErrors.gnani ?? undefined}
          inputRef={gnaniEndpointRef}
          type="url"
          placeholder="https://api.vachana.ai/stt/v3"
          hint="Only HTTPS endpoints are accepted."
        />
        <SecretField
          id="gnani-key"
          label="Gnani API key"
          value={gnaniKey}
          onChange={setGnaniKey}
          keySet={gnaniKeySet}
          helpUrl={GNANI_KEY_URL}
          helpLabel="Get a Gnani key"
          hint="Stored in Windows Credential Manager. Island never shows it back to you."
          onClear={() => {
            void clearKey("gnani");
          }}
        />
        <div className="test-row">
          <div className="test-copy-block">
            <p className="test-title">Check the voice connection</p>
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
            {testing === "gnani" ? "Testing…" : "Test connection"}
          </button>
        </div>
      </section>

      <section className="settings-section" id="cloud" aria-labelledby="cloud-title">
        <h2 id="cloud-title">Cloud answers</h2>
        <p className="section-copy">
          Questions and drafts use an OpenAI-compatible provider. The default works with Groq.
        </p>
        <Toggle
          id="cloud-enabled"
          checked={cloudEnabled}
          onChange={setCloudEnabled}
          label="Allow cloud answers"
          description="When off, Island keeps launching apps, taking notes and setting timers. Questions and drafts wait until you turn it back on."
        />
        <TextField
          id="llm-endpoint"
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
          placeholder="https://api.groq.com/openai/v1/chat/completions"
          hint="The chat completions URL for your provider."
        />
        <TextField
          id="llm-model"
          label="Model"
          value={llmModel}
          onChange={setLlmModel}
          placeholder="openai/gpt-oss-20b"
          hint="The model name exactly as the provider lists it."
        />
        <SecretField
          id="llm-key"
          label="LLM API key"
          value={llmKey}
          onChange={setLlmKey}
          keySet={llmKeySet}
          helpUrl={LLM_KEY_URL}
          helpLabel="Get a Groq key"
          hint="Used only when cloud answers are on."
          onClear={() => {
            void clearKey("llm");
          }}
        />
        <div className="test-row">
          <div className="test-copy-block">
            <p className="test-title">Check the cloud connection</p>
            <p className="test-copy">Sends a tiny prompt to confirm the endpoint, model and key.</p>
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
            {testing === "llm" ? "Testing…" : "Test connection"}
          </button>
        </div>
      </section>

      <section className="settings-section" id="startup" aria-labelledby="startup-title">
        <h2 id="startup-title">Startup</h2>
        <p className="section-copy">
          Start Island automatically when you sign in to Windows. The pill appears at the top of your screen and
          listens for <kbd>Ctrl</kbd> + <kbd>Space</kbd>.
        </p>
        <Toggle
          id="autostart-enabled"
          checked={autostartEnabled}
          onChange={setAutostartEnabled}
          label="Start Island on Windows login"
          description="When on, Island launches automatically and the pill appears at the top of your screen."
        />
      </section>

      <section className="settings-section" id="privacy" aria-labelledby="privacy-title">
        <h2 id="privacy-title">Privacy</h2>
        <p className="disclosure">OCR pixels stay local; text is masked before any cloud call.</p>
        <ul className="privacy-list">
          <li>Screen text is read with on-device Windows OCR. The screenshot never leaves this PC.</li>
          <li>
            Emails, phone numbers and card-like numbers become placeholders before any LLM request.
          </li>
          <li>API keys live in Windows Credential Manager, not in a settings file.</li>
        </ul>
      </section>

      <footer className="settings-footer">
        <div className="footer-status" aria-live="polite">
          {error ? (
            <StatusMessage tone="error">{error}</StatusMessage>
          ) : saved ? (
            <StatusMessage tone="ok">Saved.</StatusMessage>
          ) : (
            <span className="footer-hint">Changes apply to the next request.</span>
          )}
        </div>
        <button
          type="button"
          className="button-primary"
          disabled={saving}
          onClick={() => {
            void handleSave();
          }}
        >
          {saving ? "Saving…" : "Save changes"}
        </button>
      </footer>
    </div>
  );
}
