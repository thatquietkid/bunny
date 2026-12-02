import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { subscribeToOpenSettings } from "../../platform/nativeEvents";
import {
  getSettings,
  hideSettingsWindow,
  type SettingsView,
} from "../../platform/settingsEvents";
import { Onboarding } from "./Onboarding";
import { SettingsPanel } from "./SettingsPanel";
import { describeError } from "./errors";
import "./Settings.css";

type Mode = "loading" | "onboarding" | "settings" | "done";

const ONBOARDING_STEPS = ["Welcome", "Your keys", "Test", "Try it"] as const;

export function SettingsApp() {
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [mode, setMode] = useState<Mode>("loading");
  const [step, setStep] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [activeSection, setActiveSection] = useState("voice");
  const mainRef = useRef<HTMLElement>(null);

  useEffect(() => {
    let active = true;
    setError(null);
    void getSettings()
      .then((next) => {
        if (!active) return;
        setSettings(next);
        setMode(next.onboardingComplete ? "settings" : "onboarding");
      })
      .catch((loadError) => {
        if (active) setError(describeError(loadError));
      });
    return () => {
      active = false;
    };
  }, [reloadToken]);

  // Each wizard step starts at the top; otherwise a scrolled-down step can leave
  // the next heading hidden behind the rail.
  useLayoutEffect(() => {
    const main = mainRef.current;
    if (!main) return;
    const previous = main.style.scrollBehavior;
    main.style.scrollBehavior = "auto";
    main.scrollTop = 0;
    main.style.scrollBehavior = previous;
  }, [step, mode]);

  useEffect(() => {
    if (mode !== "settings") return;
    const main = mainRef.current;
    if (!main) return;

    const ids = ["voice", "cloud", "startup", "privacy"] as const;
    const update = () => {
      // Hidden or unlaid-out windows report a zero-height scrollport; keep the
      // first section active instead of jumping to the last one.
      if (main.clientHeight === 0) {
        setActiveSection("voice");
        return;
      }

      const sections = ids
        .map((id) => main.querySelector<HTMLElement>(`#${id}`))
        .filter((section): section is HTMLElement => section !== null);
      if (!sections.length) return;

      const marker = main.getBoundingClientRect().top + 120;
      let current: string = sections[0].id;
      for (const section of sections) {
        if (section.getBoundingClientRect().top <= marker) current = section.id;
      }
      if (main.scrollTop + main.clientHeight >= main.scrollHeight - 8) {
        current = sections[sections.length - 1].id;
      }
      setActiveSection(current);
    };

    main.addEventListener("scroll", update, { passive: true });
    update();
    return () => main.removeEventListener("scroll", update);
  }, [mode]);

  useEffect(() => {
    let disposed = false;
    let unsubscribe: () => void = () => undefined;

    void subscribeToOpenSettings(() => {
      if (disposed) return;
      void getSettings()
        .then((next) => {
          if (disposed) return;
          setSettings(next);
          if (next.onboardingComplete) {
            setMode("settings");
          }
        })
        .catch(() => undefined);
    })
      .then((next) => {
        if (disposed) {
          next();
          return;
        }
        unsubscribe = next;
      })
      .catch(() => undefined);

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, []);

  if (error) {
    return (
      <div className="settings-fallback">
        <div className="brand-mark" aria-hidden="true" />
        <h1>Settings could not open.</h1>
        <p>{error}</p>
        <button type="button" className="button-primary" onClick={() => setReloadToken((n) => n + 1)}>
          Try again
        </button>
      </div>
    );
  }

  if (!settings || mode === "loading") {
    return (
      <div className="settings-fallback">
        <div className="brand-mark" aria-hidden="true" />
        <p>Opening Island settings…</p>
      </div>
    );
  }

  if (mode === "done") {
    return (
      <div className="settings-done">
        <div className="done-mark" aria-hidden="true">
          <div className="brand-mark" />
        </div>
        <p className="step-count">Setup complete</p>
        <h1>Island is ready.</h1>
        <p className="lede">
          Hold <kbd>Ctrl</kbd> + <kbd>Space</kbd> and say “Open Notepad”. The tray menu opens this
          window whenever you need it.
        </p>
        <div className="done-actions">
          <button
            type="button"
            className="button-primary"
            onClick={() => {
              void hideSettingsWindow().catch(() => undefined);
            }}
          >
            Close
          </button>
          <button type="button" className="link-button" onClick={() => setMode("settings")}>
            Open settings
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="settings-shell">
      <aside className="settings-rail">
        <div className="brand">
          <div className="brand-mark" aria-hidden="true" />
          <span className="brand-name">Island</span>
        </div>

        {mode === "onboarding" ? (
          <ol className="rail-steps" aria-label="Setup steps">
            {ONBOARDING_STEPS.map((label, index) => (
              <li
                key={label}
                className={`rail-step${index < step ? " is-done" : ""}`}
                aria-current={index === step ? "step" : undefined}
              >
                <span className="rail-dot" aria-hidden="true" />
                <span>{label}</span>
              </li>
            ))}
          </ol>
        ) : (
          <nav className="rail-nav" aria-label="Settings sections">
            <a href="#voice" aria-current={activeSection === "voice" ? "location" : undefined}>
              Voice
            </a>
            <a href="#cloud" aria-current={activeSection === "cloud" ? "location" : undefined}>
              Cloud answers
            </a>
            <a href="#startup" aria-current={activeSection === "startup" ? "location" : undefined}>
              Startup
            </a>
            <a href="#privacy" aria-current={activeSection === "privacy" ? "location" : undefined}>
              Privacy
            </a>
          </nav>
        )}

        <p className="rail-note">
          Keys are kept in Windows Credential Manager. They are never written to a config file.
        </p>
        <p className="rail-shortcut">
          Hold <kbd>Ctrl</kbd> + <kbd>Space</kbd> to talk.
        </p>
      </aside>

      <main className="settings-main" ref={mainRef}>
        {mode === "onboarding" ? (
          <Onboarding
            initial={settings}
            step={step}
            onStepChange={setStep}
            onSaved={setSettings}
            onComplete={() => setMode("done")}
            onSkip={() => setMode("settings")}
          />
        ) : (
          <SettingsPanel settings={settings} onSaved={setSettings} />
        )}
      </main>
    </div>
  );
}
