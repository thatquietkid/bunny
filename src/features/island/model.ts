export const ISLAND_STATES = [
  "idle",
  "listening",
  "transcribing",
  "thinking",
  "acting",
  "responding",
  "error",
] as const;

export type IslandState = (typeof ISLAND_STATES)[number];

export interface IslandViewModel {
  state: IslandState;
  primaryText?: string;
  secondaryText?: string;
}

export interface IslandPresentation {
  ariaLabel: string;
  accent: "neutral" | "listening" | "transcribing" | "thinking" | "acting" | "responding" | "error";
  statusLabel: string;
  primaryText?: string;
  secondaryText?: string;
}

const STATE_PRESENTATIONS: Record<IslandState, IslandPresentation> = {
  idle: {
    ariaLabel: "Island is ready",
    accent: "neutral",
    statusLabel: "Ready",
  },
  listening: {
    ariaLabel: "Island is listening",
    accent: "listening",
    statusLabel: "Listening",
    primaryText: "Listening…",
    secondaryText: "Release when you are done.",
  },
  transcribing: {
    ariaLabel: "Island is transcribing",
    accent: "transcribing",
    statusLabel: "Transcribing",
    primaryText: "Getting your words…",
  },
  thinking: {
    ariaLabel: "Island is thinking",
    accent: "thinking",
    statusLabel: "Thinking",
    primaryText: "Thinking…",
  },
  acting: {
    ariaLabel: "Island is completing an action",
    accent: "acting",
    statusLabel: "On it",
    primaryText: "On it…",
  },
  responding: {
    ariaLabel: "Island is responding",
    accent: "responding",
    statusLabel: "Done",
  },
  error: {
    ariaLabel: "Island needs another try",
    accent: "error",
    statusLabel: "Something went wrong",
    primaryText: "That didn't work — let's try again.",
  },
};

export function isIslandState(value: unknown): value is IslandState {
  return typeof value === "string" && ISLAND_STATES.includes(value as IslandState);
}

export function defaultViewModel(
  state: IslandState,
  primaryText?: string,
  secondaryText?: string,
): IslandViewModel {
  return { state, primaryText, secondaryText };
}

export function statePresentation(model: IslandViewModel): IslandPresentation {
  const defaults = STATE_PRESENTATIONS[model.state];

  return {
    ...defaults,
    primaryText: presentationText(model.primaryText, defaults.primaryText),
    secondaryText: presentationText(model.secondaryText, defaults.secondaryText),
  };
}

function presentationText(value: string | undefined, fallback: string | undefined): string | undefined {
  return value?.trim() ? value : fallback;
}
