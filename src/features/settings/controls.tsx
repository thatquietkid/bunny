import { useId, useState, type ReactNode, type Ref } from "react";
import { openHelpUrl } from "../../platform/settingsEvents";

interface TextFieldProps {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  hint?: ReactNode;
  error?: string;
  placeholder?: string;
  type?: "text" | "url" | "password";
  disabled?: boolean;
  autoComplete?: string;
  inputRef?: Ref<HTMLInputElement>;
  onBlur?: () => void;
}

export function TextField({
  id,
  label,
  value,
  onChange,
  hint,
  error,
  placeholder,
  type = "text",
  disabled = false,
  autoComplete,
  inputRef,
  onBlur,
}: TextFieldProps) {
  return (
    <div className={`field${disabled ? " is-disabled" : ""}`}>
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        ref={inputRef}
        type={type}
        value={value}
        placeholder={placeholder}
        autoComplete={autoComplete}
        aria-invalid={error ? true : undefined}
        aria-describedby={error ? `${id}-error` : undefined}
        disabled={disabled}
        onBlur={onBlur}
        onChange={(event) => onChange(event.target.value)}
        spellCheck={false}
      />
      {error ? (
        <p className="field-error" id={`${id}-error`}>
          {error}
        </p>
      ) : null}
      {hint ? <p className="field-hint">{hint}</p> : null}
    </div>
  );
}

interface SecretFieldProps {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  keySet: boolean;
  helpUrl: string;
  helpLabel: string;
  hint?: ReactNode;
  error?: string;
  disabled?: boolean;
  inputRef?: Ref<HTMLInputElement>;
  onClear: () => void;
}

export function SecretField({
  id,
  label,
  value,
  onChange,
  keySet,
  helpUrl,
  helpLabel,
  hint,
  error,
  disabled = false,
  inputRef,
  onClear,
}: SecretFieldProps) {
  const [visible, setVisible] = useState(false);
  const [confirmingClear, setConfirmingClear] = useState(false);

  return (
    <div className={`field${disabled ? " is-disabled" : ""}`}>
      <div className="field-heading">
        <label htmlFor={id}>{label}</label>
        <span className={`key-state${keySet ? " is-saved" : ""}`}>
          <span className="key-state-dot" aria-hidden="true" />
          {keySet ? "Saved in Credential Manager" : "Not saved yet"}
        </span>
      </div>
      <div className="secret-row">
        <div className="secret-input">
          <input
            id={id}
            ref={inputRef}
            type={visible ? "text" : "password"}
            value={value}
            placeholder={keySet ? "Enter a new key to replace the saved one" : "Paste your API key"}
            autoComplete="off"
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? `${id}-error` : undefined}
            disabled={disabled}
            spellCheck={false}
            onChange={(event) => onChange(event.target.value)}
          />
          <button
            type="button"
            className="secret-reveal"
            aria-label={visible ? "Hide key" : "Show key"}
            aria-pressed={visible}
            disabled={disabled}
            onClick={() => setVisible((current) => !current)}
          >
            {visible ? "Hide" : "Show"}
          </button>
        </div>
      </div>
      {error ? (
        <p className="field-error" id={`${id}-error`}>
          {error}
        </p>
      ) : null}
      {hint ? <p className="field-hint">{hint}</p> : null}
      <div className="field-links">
        <button
          type="button"
          className="link-button"
          onClick={() => {
            void openHelpUrl(helpUrl).catch(() => undefined);
          }}
        >
          {helpLabel}
        </button>
        {keySet && confirmingClear ? (
          <span className="key-remove-confirm" role="group" aria-label="Confirm key removal">
            <span>Remove this key?</span>
            <button
              type="button"
              className="link-button link-button--danger"
              onClick={() => {
                setConfirmingClear(false);
                onClear();
              }}
            >
              Remove
            </button>
            <button
              type="button"
              className="link-button link-button--quiet"
              onClick={() => setConfirmingClear(false)}
            >
              Cancel
            </button>
          </span>
        ) : keySet ? (
          <button
            type="button"
            className="link-button link-button--quiet"
            onClick={() => setConfirmingClear(true)}
          >
            Remove saved key
          </button>
        ) : null}
      </div>
    </div>
  );
}

interface ToggleProps {
  id?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  description?: string;
  disabled?: boolean;
}

export function Toggle({ id, checked, onChange, label, description, disabled = false }: ToggleProps) {
  const fallbackId = useId();
  const fieldId = id ?? fallbackId;
  const descriptionId = description ? `${fieldId}-description` : undefined;

  return (
    <div className={`toggle${disabled ? " is-disabled" : ""}`}>
      <button
        type="button"
        id={fieldId}
        role="switch"
        aria-checked={checked}
        aria-label={label}
        aria-describedby={descriptionId}
        className="toggle-track"
        disabled={disabled}
        onClick={() => onChange(!checked)}
      >
        <span className="toggle-thumb" aria-hidden="true" />
      </button>
      <div className="toggle-copy">
        <span className="toggle-label">{label}</span>
        {description ? (
          <span className="toggle-description" id={descriptionId}>
            {description}
          </span>
        ) : null}
      </div>
    </div>
  );
}

export function StatusMessage({
  tone,
  children,
}: {
  tone: "ok" | "error" | "neutral";
  children: ReactNode;
}) {
  return (
    <p className={`status-message is-${tone}`} role={tone === "error" ? "alert" : "status"}>
      {children}
    </p>
  );
}
