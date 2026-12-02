import { invoke, isTauri } from "@tauri-apps/api/core";

export interface SettingsView {
  gnaniEndpoint: string;
  llmEndpoint: string;
  llmModel: string;
  cloudEnabled: boolean;
  onboardingComplete: boolean;
  autostartEnabled: boolean;
  gnaniKeySet: boolean;
  llmKeySet: boolean;
}

export interface SaveSettingsInput {
  gnaniApiKey?: string;
  llmApiKey?: string;
  clearGnaniKey?: boolean;
  clearLlmKey?: boolean;
  gnaniEndpoint?: string;
  llmEndpoint?: string;
  llmModel?: string;
  cloudEnabled?: boolean;
  onboardingComplete?: boolean;
  autostartEnabled?: boolean;
}

export interface TestConnectionInput {
  target: "gnani" | "llm";
  apiKey?: string;
  endpoint?: string;
  model?: string;
}

export interface ConnectionTestResult {
  ok: boolean;
  message: string;
  /** Set by browser-preview stubs: the check cannot run outside the desktop app. */
  desktopOnly?: boolean;
}

export interface MicrophoneStatus {
  available: boolean;
  device: string | null;
  message: string;
  /** Set by browser-preview stubs: the check cannot run outside the desktop app. */
  desktopOnly?: boolean;
}

export const GNANI_KEY_URL = "https://app.gnani.ai/voice/api-keys";
export const LLM_KEY_URL = "https://console.groq.com/keys";

const previewSettings: SettingsView = {
  gnaniEndpoint: "https://api.vachana.ai/stt/v3",
  llmEndpoint: "https://api.groq.com/openai/v1/chat/completions",
  llmModel: "openai/gpt-oss-20b",
  cloudEnabled: true,
  onboardingComplete: false,
  autostartEnabled: false,
  gnaniKeySet: false,
  llmKeySet: false,
};

export async function getSettings(): Promise<SettingsView> {
  if (!isTauri()) {
    return { ...previewSettings };
  }
  return invoke<SettingsView>("get_settings");
}

export async function saveSettings(input: SaveSettingsInput): Promise<SettingsView> {
  if (!isTauri()) {
    Object.assign(previewSettings, {
      gnaniEndpoint: input.gnaniEndpoint ?? previewSettings.gnaniEndpoint,
      llmEndpoint: input.llmEndpoint ?? previewSettings.llmEndpoint,
      llmModel: input.llmModel ?? previewSettings.llmModel,
      cloudEnabled: input.cloudEnabled ?? previewSettings.cloudEnabled,
      onboardingComplete:
        input.onboardingComplete ?? previewSettings.onboardingComplete,
      autostartEnabled:
        input.autostartEnabled ?? previewSettings.autostartEnabled,
      gnaniKeySet:
        input.clearGnaniKey === true
          ? false
          : previewSettings.gnaniKeySet ||
            Boolean(input.gnaniApiKey?.trim()),
      llmKeySet:
        input.clearLlmKey === true
          ? false
          : previewSettings.llmKeySet || Boolean(input.llmApiKey?.trim()),
    });
    return { ...previewSettings };
  }
  return invoke<SettingsView>("save_settings", { request: input });
}

export async function testConnection(
  input: TestConnectionInput,
): Promise<ConnectionTestResult> {
  if (!isTauri()) {
    return {
      ok: false,
      message: "Connection tests run in the desktop app.",
      desktopOnly: true,
    };
  }
  return invoke<ConnectionTestResult>("test_connection", { request: input });
}

export async function getMicrophoneStatus(): Promise<MicrophoneStatus> {
  if (!isTauri()) {
    return {
      available: false,
      device: null,
      message: "Microphone checks run in the desktop app.",
      desktopOnly: true,
    };
  }
  return invoke<MicrophoneStatus>("microphone_status");
}

export async function openHelpUrl(url: string): Promise<void> {
  if (!isTauri()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  return invoke<void>("open_help_url", { url });
}

export async function hideSettingsWindow(): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("hide_settings_window");
}

export async function setAutostart(enabled: boolean): Promise<void> {
  if (!isTauri()) {
    return;
  }
  return invoke<void>("set_autostart", { enabled });
}