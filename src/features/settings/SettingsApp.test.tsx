import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { subscribeToOpenSettings } from "../../platform/nativeEvents";
import {
  getMicrophoneStatus,
  getSettings,
  hideSettingsWindow,
  saveSettings,
  setAutostart,
  testConnection,
  type SettingsView,
} from "../../platform/settingsEvents";
import { SettingsApp } from "./SettingsApp";

vi.mock("../../platform/nativeEvents", () => ({
  subscribeToOpenSettings: vi.fn(),
}));

vi.mock("../../platform/settingsEvents", () => ({
  GNANI_KEY_URL: "https://app.gnani.ai/voice/api-keys",
  LLM_KEY_URL: "https://console.groq.com/keys",
  getSettings: vi.fn(),
  saveSettings: vi.fn(),
  testConnection: vi.fn(),
  setAutostart: vi.fn(),
  getMicrophoneStatus: vi.fn(),
  openHelpUrl: vi.fn(),
  hideSettingsWindow: vi.fn(),
}));

const completeSettings: SettingsView = {
  gnaniEndpoint: "https://api.vachana.ai/stt/v3",
  llmEndpoint: "https://api.groq.com/openai/v1/chat/completions",
  llmModel: "openai/gpt-oss-20b",
  cloudEnabled: true,
  onboardingComplete: true,
  autostartEnabled: false,
  gnaniKeySet: true,
  llmKeySet: true,
};

const firstRunSettings: SettingsView = {
  ...completeSettings,
  onboardingComplete: false,
  autostartEnabled: false,
  gnaniKeySet: false,
  llmKeySet: false,
};

describe("SettingsApp", () => {
  beforeEach(() => {
    vi.mocked(subscribeToOpenSettings).mockResolvedValue(() => undefined);
    vi.mocked(getMicrophoneStatus).mockResolvedValue({
      available: true,
      device: "Test microphone",
      message: "Microphone ready at 48000 Hz.",
    });
    vi.mocked(testConnection).mockResolvedValue({
      ok: true,
      message: "Gnani accepted the key.",
    });
    vi.mocked(hideSettingsWindow).mockResolvedValue();
    vi.mocked(setAutostart).mockResolvedValue();
    vi.mocked(saveSettings).mockImplementation(async (input) => ({
      ...completeSettings,
      ...input,
      onboardingComplete: input.onboardingComplete ?? false,
      gnaniKeySet: input.clearGnaniKey
        ? false
        : completeSettings.gnaniKeySet || Boolean(input.gnaniApiKey?.trim()),
      llmKeySet: input.clearLlmKey
        ? false
        : completeSettings.llmKeySet || Boolean(input.llmApiKey?.trim()),
    }));
    vi.mocked(getSettings).mockReset();
    vi.mocked(saveSettings).mockClear();
  });

  it("starts first-run users in the onboarding wizard", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);

    render(<SettingsApp />);

    expect(await screen.findByRole("heading", { name: "Meet Island." })).toBeVisible();
    expect(await screen.findByText("Microphone ready at 48000 Hz.")).toBeVisible();
    expect(screen.getByRole("list", { name: "Setup steps" })).toBeVisible();
  });

  it("labels browser-preview checks as desktop only instead of failures", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);
    vi.mocked(getMicrophoneStatus).mockResolvedValue({
      available: false,
      device: null,
      message: "Microphone checks run in the desktop app.",
      desktopOnly: true,
    });
    vi.mocked(testConnection).mockResolvedValue({
      ok: false,
      message: "Connection tests run in the desktop app.",
      desktopOnly: true,
    });

    render(<SettingsApp />);

    expect(await screen.findByText("Desktop only")).not.toHaveClass("is-error");

    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    fireEvent.change(await screen.findByLabelText("Gnani API key"), {
      target: { value: "gnani-test-key" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { name: "Make sure it works." })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Test voice" }));

    const result = await screen.findByText("Connection tests run in the desktop app.");
    expect(result).toHaveClass("is-neutral");
    expect(result).toHaveAttribute("role", "status");
  });

  it("opens the settings form when onboarding is already complete", async () => {
    vi.mocked(getSettings).mockResolvedValue(completeSettings);

    render(<SettingsApp />);

    expect(await screen.findByRole("heading", { name: "Settings" })).toBeVisible();
    expect(screen.getByRole("switch", { name: "Allow cloud answers" })).toBeChecked();
    expect(screen.getByRole("heading", { name: "Privacy" })).toBeVisible();
    expect(screen.getByRole("link", { name: "Startup" })).toHaveAttribute("href", "#startup");
    expect(screen.getByRole("link", { name: "Voice" })).toHaveAttribute(
      "aria-current",
      "location",
    );
  });

  it("saves keys before moving to the connection checks", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);

    render(<SettingsApp />);

    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { name: "Your keys." })).toBeVisible();

    fireEvent.change(screen.getByLabelText("Gnani API key"), {
      target: { value: "gnani-test-key" },
    });
    fireEvent.change(screen.getByLabelText("LLM API key"), {
      target: { value: "llm-test-key" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    await waitFor(() =>
      expect(saveSettings).toHaveBeenCalledWith(
        expect.objectContaining({
          gnaniApiKey: "gnani-test-key",
          llmApiKey: "llm-test-key",
          onboardingComplete: false,
        }),
      ),
    );
    expect(await screen.findByRole("heading", { name: "Make sure it works." })).toBeVisible();
  });

  it("stays on the key step until a Gnani key is entered", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);

    render(<SettingsApp />);

    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));

    expect(
      await screen.findByText(
        "Enter your Gnani API key to continue. Voice needs it to transcribe.",
      ),
    ).toBeVisible();
    expect(screen.getByLabelText("Gnani API key")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("heading", { name: "Your keys." })).toBeVisible();
    expect(saveSettings).not.toHaveBeenCalled();
  });

  it("tests the voice connection from the wizard", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);

    render(<SettingsApp />);

    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    fireEvent.change(screen.getByLabelText("Gnani API key"), {
      target: { value: "gnani-test-key" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { name: "Make sure it works." })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Test voice" }));

    expect(await screen.findByText("Gnani accepted the key.")).toBeVisible();
    expect(testConnection).toHaveBeenCalledWith(
      expect.objectContaining({ target: "gnani" }),
    );
  });

  it("finishes onboarding, shows the privacy disclosure, and closes cleanly", async () => {
    vi.mocked(getSettings).mockResolvedValue(firstRunSettings);

    render(<SettingsApp />);

    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    fireEvent.change(screen.getByLabelText("Gnani API key"), {
      target: { value: "gnani-test-key" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { name: "Make sure it works." })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByRole("heading", { name: "Try your first command." })).toBeVisible();
    expect(
      screen.getByText("OCR pixels stay local; text is masked before any cloud call."),
    ).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Run it now" }));
    expect(await screen.findByText(/Run it now works in the desktop app/)).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Finish setup" }));

    expect(await screen.findByRole("heading", { name: "Island is ready." })).toBeVisible();
    expect(saveSettings).toHaveBeenLastCalledWith(
      expect.objectContaining({ onboardingComplete: true }),
    );

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(hideSettingsWindow).toHaveBeenCalled();
  });

  it("validates endpoints before saving and focuses the field", async () => {
    vi.mocked(getSettings).mockResolvedValue(completeSettings);

    render(<SettingsApp />);

    fireEvent.change(await screen.findByLabelText("Gnani endpoint"), {
      target: { value: "http://insecure.example.com/stt" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));

    expect(await screen.findByText("Gnani endpoint must start with https://.")).toBeVisible();
    expect(screen.getByLabelText("Gnani endpoint")).toHaveAttribute("aria-invalid", "true");
    expect(saveSettings).not.toHaveBeenCalled();
  });

  it("asks before removing a saved key", async () => {
    vi.mocked(getSettings).mockResolvedValue(completeSettings);

    render(<SettingsApp />);

    fireEvent.click((await screen.findAllByRole("button", { name: "Remove saved key" }))[0]);
    expect(screen.getByText("Remove this key?")).toBeVisible();
    expect(saveSettings).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Remove" }));

    await waitFor(() =>
      expect(saveSettings).toHaveBeenCalledWith(
        expect.objectContaining({ clearGnaniKey: true }),
      ),
    );
  });

  it("saves changed settings from the settings form", async () => {
    vi.mocked(getSettings).mockResolvedValue(completeSettings);

    render(<SettingsApp />);

    const autostartToggle = await screen.findByLabelText("Start Island on Windows login");
    fireEvent.click(autostartToggle);
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));

    await waitFor(() => expect(setAutostart).toHaveBeenCalledWith(true));
    expect(saveSettings).toHaveBeenCalledWith(
      expect.objectContaining({ autostartEnabled: true }),
    );
    expect(await screen.findByText("Saved.")).toBeVisible();
  });
});
