import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  demoTranscript,
  getBudgetStatus,
  getDiagnostics,
  getSessionStatus,
  respondToApproval,
  subscribeToAgent,
  subscribeToAudioLevel,
  subscribeToSessionStatus,
  subscribeToTranscript,
  type AgentEvent,
} from "../platform/sessionEvents";
import { App } from "./App";

vi.mock("../platform/sessionEvents", () => ({
  getSessionStatus: vi.fn(),
  subscribeToSessionStatus: vi.fn(),
  subscribeToTranscript: vi.fn(),
  subscribeToAgent: vi.fn(),
  subscribeToAudioLevel: vi.fn(),
  getDiagnostics: vi.fn(),
  getBudgetStatus: vi.fn(),
  demoTranscript: vi.fn(),
  startVoiceInput: vi.fn(),
  stopVoiceInput: vi.fn(),
  respondToApproval: vi.fn(),
  setDemoLayout: vi.fn(),
}));

describe("App", () => {
  beforeEach(() => {
    vi.mocked(getSessionStatus).mockReset();
    vi.mocked(getSessionStatus).mockResolvedValue(null);
    vi.mocked(subscribeToSessionStatus).mockReset();
    vi.mocked(subscribeToSessionStatus).mockResolvedValue(() => undefined);
    vi.mocked(subscribeToTranscript).mockReset();
    vi.mocked(subscribeToTranscript).mockResolvedValue(() => undefined);
    vi.mocked(subscribeToAgent).mockReset();
    vi.mocked(subscribeToAgent).mockResolvedValue(() => undefined);
    vi.mocked(subscribeToAudioLevel).mockReset();
    vi.mocked(subscribeToAudioLevel).mockResolvedValue(() => undefined);
    vi.mocked(getDiagnostics).mockReset();
    vi.mocked(getDiagnostics).mockResolvedValue(null);
    vi.mocked(getBudgetStatus).mockReset();
    vi.mocked(getBudgetStatus).mockResolvedValue(null);
    vi.mocked(demoTranscript).mockReset();
    vi.mocked(demoTranscript).mockResolvedValue();
    vi.mocked(respondToApproval).mockReset();
    vi.mocked(respondToApproval).mockResolvedValue();
  });

  it("renders the Island application landmark", () => {
    render(<App />);

    expect(screen.getByRole("main", { name: "Island" })).toBeInTheDocument();
  });

  it("hydrates a hotkey conflict before a session subscription callback runs", async () => {
    vi.mocked(getSessionStatus).mockResolvedValue({
      phase: "idle",
      severity: "error",
      message: "Ctrl+Space is unavailable. Another app may be using it.",
    });

    render(<App />);

    expect(await screen.findByText("Ctrl+Space is unavailable. Another app may be using it.")).toBeVisible();
    expect(subscribeToSessionStatus).toHaveBeenCalled();
  });

  it("opens the demo panel on Ctrl+D", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });

    expect(screen.getByRole("region", { name: "Demo controls" })).toBeVisible();
  });

  it("opens the demo panel on Ctrl+Shift+D", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "D", ctrlKey: true, shiftKey: true });

    expect(screen.getByRole("region", { name: "Demo controls" })).toBeVisible();
  });

  it("clears the demo input after sending", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    const input = screen.getByPlaceholderText(/Note: buy milk/);
    fireEvent.change(input, { target: { value: "Open Notepad" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(input).toHaveValue("");
  });

  it("does not open demo mode during an active session", async () => {
    vi.mocked(getSessionStatus).mockResolvedValue({
      phase: "recording",
      severity: "none",
      message: null,
    });

    render(<App />);

    expect(await screen.findByText("Listening")).toBeVisible();
    fireEvent.keyDown(window, { key: "d", ctrlKey: true });

    expect(screen.queryByRole("region", { name: "Demo controls" })).not.toBeInTheDocument();
  });

  it("closes demo mode from the Close button and Escape", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("region", { name: "Demo controls" })).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    expect(screen.getByRole("region", { name: "Demo controls" })).toBeVisible();
    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByRole("region", { name: "Demo controls" })).not.toBeInTheDocument();
  });

  it("reports demo commands as desktop-only instead of leaving Thinking on screen", () => {
    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    fireEvent.change(screen.getByPlaceholderText(/Note: buy milk/), {
      target: { value: "Open Notepad" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(
      screen.getByText("Demo commands run in the desktop app. Open Island and try again."),
    ).toBeVisible();
    expect(screen.queryByText("Thinking")).not.toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Note: buy milk/)).toHaveValue("");
  });

  it("loads diagnostics when the overlay is opened", async () => {
    vi.mocked(getDiagnostics).mockResolvedValue({
      tier0_rules: {
        name: "Rules engine",
        available: true,
        details: "7 regex patterns",
        latency_ms: "< 20",
        patterns: 7,
      },
      tier1_classifier: {
        name: "Classifier",
        available: true,
        details: "Intent + confidence + slot extraction",
        latency_ms: "2-50",
        threshold: 0.37,
        backend: "stub",
      },
      tier2_planner: {
        name: "Bounded planner + DAG executor",
        available: true,
        details: "Micro-planner emits ≤4 steps at depth ≤2",
        max_steps: 4,
        max_depth: 2,
        parallel_execution: true,
      },
      tools: {
        name: "Tools",
        available: true,
        details: "Safe tools run immediately",
        count: 7,
        names: ["app.launch", "timer.set"],
      },
      timer_backend: {
        name: "Windows Clock automation",
        available: true,
        details: "timer.set creates a Clock timer",
      },
      privacy: {
        name: "PII masking before the LLM",
        available: true,
        details: "Emails, phone numbers and card numbers are masked",
        placeholders: ["[email]", "[phone]", "[number]"],
      },
      undo: {
        name: "Undo",
        available: true,
        details: "Undo pill",
        window_seconds: 5,
        capacity: 10,
      },
      approval: {
        name: "Approval",
        available: true,
        details: "Confirm before risky tools",
        window_seconds: 30,
        max_pending: 8,
      },
      stt: {
        name: "Gnani",
        available: true,
        details: "Sidecar worker",
        provider: "gnani",
        endpoint: "https://api.vachana.ai/stt/v3",
      },
      llm: {
        name: "LLM",
        available: true,
        details: "Groq",
        model: "openai/gpt-oss-20b",
        endpoint: "https://api.groq.com/openai/v1/chat/completions",
      },
      budget_status: {
        stt: { stage: "stt", budget_ms: 300, p50_ms: 150, p95_ms: 200, exceeded: false, severity: "ok" },
        router: { stage: "router", budget_ms: 5, p50_ms: 2, p95_ms: 3, exceeded: false, severity: "ok" },
        classifier: { stage: "classifier", budget_ms: 200, p50_ms: 100, p95_ms: 250, exceeded: false, severity: "warning" },
        planner: { stage: "planner", budget_ms: 600, p50_ms: 400, p95_ms: 500, exceeded: false, severity: "ok" },
        tool: { stage: "tool", budget_ms: 300, p50_ms: 200, p95_ms: 280, exceeded: false, severity: "ok" },
        total: { stage: "total", budget_ms: 1800, p50_ms: 1200, p95_ms: 1600, exceeded: false, severity: "ok" },
      },
      router_hit_rate: 75,
      min_router_hit_rate: 60,
    });

    vi.mocked(getBudgetStatus).mockResolvedValue({
      budget_status: {
        stt: { stage: "stt", budget_ms: 300, p50_ms: 150, p95_ms: 200, exceeded: false, severity: "ok" },
        router: { stage: "router", budget_ms: 5, p50_ms: 2, p95_ms: 3, exceeded: false, severity: "ok" },
        classifier: { stage: "classifier", budget_ms: 200, p50_ms: 100, p95_ms: 250, exceeded: false, severity: "warning" },
        planner: { stage: "planner", budget_ms: 600, p50_ms: 400, p95_ms: 500, exceeded: false, severity: "ok" },
        tool: { stage: "tool", budget_ms: 300, p50_ms: 200, p95_ms: 280, exceeded: false, severity: "ok" },
        total: { stage: "total", budget_ms: 1800, p50_ms: 1200, p95_ms: 1600, exceeded: false, severity: "ok" },
      },
      router_hit_rate: 75,
      min_router_hit_rate: 60,
    });

    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    fireEvent.click(screen.getByRole("button", { name: "Show diagnostics" }));

    expect(await screen.findByText(/openai\/gpt-oss-20b/)).toBeVisible();
    expect(screen.getByText("app.launch, timer.set")).toBeVisible();
    expect(screen.getByText(/Emails, phone numbers and card numbers are masked/)).toBeVisible();
  });

  it("reports how many details were masked before the LLM saw them", async () => {
    let agent: ((event: AgentEvent) => void) | undefined;
    vi.mocked(subscribeToAgent).mockImplementation(async (listener) => {
      agent = listener;
      return () => undefined;
    });

    render(<App />);

    await waitFor(() => expect(agent).toBeTypeOf("function"));
    agent!({ kind: "acting", sessionId: 1, tool: "clipboard.read", tier: "fallback" });
    agent!({ kind: "privacyMasked", sessionId: 1, redactions: 2 });

    expect(await screen.findByTestId("island-privacy-note")).toHaveTextContent(
      "2 personal details masked before sending to the LLM.",
    );
  });

  it("asks before a risky action and sends the answer back", async () => {
    let agent: ((event: AgentEvent) => void) | undefined;
    vi.mocked(subscribeToAgent).mockImplementation(async (listener) => {
      agent = listener;
      return () => undefined;
    });

    render(<App />);

    await waitFor(() => expect(agent).toBeTypeOf("function"));
    agent!({
      kind: "approvalPending",
      sessionId: 7,
      approvalId: 42,
      tool: "timer.cancel",
      summary: "Cancel timer #1",
      expiresInMs: 30_000,
      tier: "rules",
    });

    expect(await screen.findByText("Can I do that?")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Do it" }));

    await waitFor(() => expect(respondToApproval).toHaveBeenCalledWith(7, 42, true));
  });

  it("reports budget status in diagnostics", async () => {
    vi.mocked(getDiagnostics).mockResolvedValue({
      tier0_rules: {
        name: "Rules engine",
        available: true,
        details: "7 regex patterns",
        latency_ms: "< 20",
        patterns: 7,
      },
      tier1_classifier: {
        name: "Classifier",
        available: true,
        details: "Intent + confidence + slot extraction",
        latency_ms: "2-50",
        threshold: 0.37,
        backend: "stub",
      },
      tier2_planner: {
        name: "Bounded planner + DAG executor",
        available: true,
        details: "Micro-planner emits ≤4 steps at depth ≤2",
        max_steps: 4,
        max_depth: 2,
        parallel_execution: true,
      },
      tools: {
        name: "Tools",
        available: true,
        details: "Safe tools run immediately",
        count: 7,
        names: ["app.launch", "timer.set"],
      },
      timer_backend: {
        name: "Windows Clock automation",
        available: true,
        details: "timer.set creates a Clock timer",
      },
      privacy: {
        name: "PII masking before the LLM",
        available: true,
        details: "Emails, phone numbers and card numbers are masked",
        placeholders: ["[email]", "[phone]", "[number]"],
      },
      undo: {
        name: "Undo",
        available: true,
        details: "Undo pill",
        window_seconds: 5,
        capacity: 10,
      },
      approval: {
        name: "Approval",
        available: true,
        details: "Confirm before risky tools",
        window_seconds: 30,
        max_pending: 8,
      },
      stt: {
        name: "Gnani",
        available: true,
        details: "Sidecar worker",
        provider: "gnani",
        endpoint: "https://api.vachana.ai/stt/v3",
      },
      llm: {
        name: "LLM",
        available: true,
        details: "Groq",
        model: "openai/gpt-oss-20b",
        endpoint: "https://api.groq.com/openai/v1/chat/completions",
      },
      budget_status: {
        stt: { stage: "stt", budget_ms: 300, p50_ms: 150, p95_ms: 200, exceeded: false, severity: "ok" },
        router: { stage: "router", budget_ms: 5, p50_ms: 2, p95_ms: 3, exceeded: false, severity: "ok" },
        classifier: { stage: "classifier", budget_ms: 200, p50_ms: 100, p95_ms: 250, exceeded: false, severity: "warning" },
        planner: { stage: "planner", budget_ms: 600, p50_ms: 400, p95_ms: 500, exceeded: false, severity: "ok" },
        tool: { stage: "tool", budget_ms: 300, p50_ms: 200, p95_ms: 280, exceeded: false, severity: "ok" },
        total: { stage: "total", budget_ms: 1800, p50_ms: 1200, p95_ms: 1600, exceeded: false, severity: "ok" },
      },
      router_hit_rate: 75,
      min_router_hit_rate: 60,
    });

    vi.mocked(getBudgetStatus).mockResolvedValue({
      budget_status: {
        stt: { stage: "stt", budget_ms: 300, p50_ms: 150, p95_ms: 200, exceeded: false, severity: "ok" },
        router: { stage: "router", budget_ms: 5, p50_ms: 2, p95_ms: 3, exceeded: false, severity: "ok" },
        classifier: { stage: "classifier", budget_ms: 200, p50_ms: 100, p95_ms: 250, exceeded: false, severity: "warning" },
        planner: { stage: "planner", budget_ms: 600, p50_ms: 400, p95_ms: 500, exceeded: false, severity: "ok" },
        tool: { stage: "tool", budget_ms: 300, p50_ms: 200, p95_ms: 280, exceeded: false, severity: "ok" },
        total: { stage: "total", budget_ms: 1800, p50_ms: 1200, p95_ms: 1600, exceeded: false, severity: "ok" },
      },
      router_hit_rate: 75,
      min_router_hit_rate: 60,
    });

    render(<App />);

    fireEvent.keyDown(window, { key: "d", ctrlKey: true });
    fireEvent.click(screen.getByRole("button", { name: "Show diagnostics" }));

    expect(await screen.findByText(/Budget Status/)).toBeVisible();
    expect(await screen.findByText(/Router hit rate: 75\.0%/)).toBeVisible();
  });

  it("returns the pill to idle after showing a reply", async () => {
    vi.useFakeTimers();
    let agent: ((event: AgentEvent) => void) | undefined;
    vi.mocked(subscribeToAgent).mockImplementation(async (listener) => {
      agent = listener;
      return () => undefined;
    });

    render(<App />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(agent).toBeTypeOf("function");

    act(() => {
      agent!({
        kind: "toolResult",
        sessionId: 1,
        tool: "timer.set",
        display: "Timer #1 set for 5 minutes",
        undoId: null,
        tier: "classifier",
      });
    });
    expect(screen.getByText("Timer #1 set for 5 minutes")).toBeVisible();
    expect(screen.getByTestId("island")).toHaveAttribute("data-state", "responding");

    act(() => {
      vi.advanceTimersByTime(5_000);
    });

    expect(screen.queryByText("Timer #1 set for 5 minutes")).not.toBeInTheDocument();
    expect(screen.getByTestId("island")).toHaveAttribute("data-state", "idle");
    vi.useRealTimers();
  });

  it("keeps the pill open while an approval is pending", async () => {
    vi.useFakeTimers();
    let agent: ((event: AgentEvent) => void) | undefined;
    vi.mocked(subscribeToAgent).mockImplementation(async (listener) => {
      agent = listener;
      return () => undefined;
    });

    render(<App />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    act(() => {
      agent!({
        kind: "approvalPending",
        sessionId: 1,
        approvalId: 9,
        tool: "timer.cancel",
        summary: "Cancel timer #1",
        expiresInMs: 30_000,
        tier: "rules",
      });
      vi.advanceTimersByTime(10_000);
    });

    expect(screen.getByText("Can I do that?")).toBeVisible();
    expect(screen.getByTestId("island")).not.toHaveAttribute("data-state", "idle");
    vi.useRealTimers();
  });
});