import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Island } from "./Island";
import { defaultViewModel, type IslandState } from "./model";

describe("Island", () => {
  it.each<IslandState>([
    "idle",
    "listening",
    "transcribing",
    "thinking",
    "acting",
    "responding",
    "error",
  ])("renders the %s state", (state) => {
    render(<Island model={defaultViewModel(state)} />);

    expect(screen.getByTestId("island")).toHaveAttribute("data-state", state);
    expect(screen.getByRole("status")).toHaveAccessibleName();
  });

  it("renders a long response in the response region", () => {
    const response = "A concise answer ".repeat(40).trimEnd();
    render(<Island model={defaultViewModel("responding", response)} />);

    expect(screen.getByTestId("island-primary-text")).toHaveTextContent(response);
  });

  it("keeps interactive controls out of the live region", () => {
    render(
      <Island
        model={defaultViewModel("responding", "Lima is the capital of Peru.")}
        approval={{ summary: "Cancel timer #1", onApprove: vi.fn(), onReject: vi.fn() }}
        onDismiss={vi.fn()}
      />,
    );

    const status = screen.getByRole("status");
    expect(status).toHaveAccessibleName("Island is responding");
    expect(within(status).queryByRole("button")).toBeNull();
    expect(screen.getByRole("button", { name: "Do it" })).toBeInTheDocument();
  });

  it("copies the answer and dismisses the card", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const onDismiss = vi.fn();
    render(
      <Island
        model={defaultViewModel("responding", "Lima is the capital of Peru.")}
        onDismiss={onDismiss}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Copy answer" }));

    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("Lima is the capital of Peru."),
    );
    expect(await screen.findByText("Copied")).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Dismiss answer" }));
    expect(onDismiss).toHaveBeenCalledOnce();
  });

  it("uses assistant language instead of backend state names", () => {
    render(<Island model={defaultViewModel("responding", "Notepad is open.")} />);

    expect(screen.getByText("Done")).toBeInTheDocument();
    expect(screen.queryByText("responding")).not.toBeInTheDocument();
    expect(screen.queryByTestId("island-tier-badge")).toBeNull();
  });

  it("lets the user approve or reject a held action", () => {
    const onApprove = vi.fn();
    const onReject = vi.fn();
    render(
      <Island
        model={defaultViewModel("acting", "Can I do that?", "Cancel timer #1")}
        approval={{ summary: "Cancel timer #1", onApprove, onReject }}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Do it" }));
    fireEvent.click(screen.getByRole("button", { name: "No" }));

    expect(onApprove).toHaveBeenCalledOnce();
    expect(onReject).toHaveBeenCalledOnce();
  });

  it("starts voice input from the idle orb", () => {
    const onVoiceOrbToggle = vi.fn();
    render(<Island model={defaultViewModel("idle")} onVoiceOrbToggle={onVoiceOrbToggle} />);

    const orb = screen.getByRole("button", { name: "Start voice input" });
    expect(orb).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(orb);

    expect(onVoiceOrbToggle).toHaveBeenCalledWith(true);
  });

  it("stops voice input from the listening orb", () => {
    const onVoiceOrbToggle = vi.fn();
    render(<Island model={defaultViewModel("listening")} onVoiceOrbToggle={onVoiceOrbToggle} />);

    const orb = screen.getByRole("button", { name: "Stop voice input" });
    expect(orb).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(orb);

    expect(onVoiceOrbToggle).toHaveBeenCalledWith(false);
  });
});
