import { ISLAND_STATES, defaultViewModel, type IslandState, type IslandViewModel } from "./model";
import "./StatePreview.css";

interface StatePreviewProps {
  selectedState: IslandState;
  onSelect: (model: IslandViewModel) => void;
}

const PREVIEW_CONTENT: Partial<Record<IslandState, readonly [string, string?]>> = {
  transcribing: ["Summarize the last thing I copied", "Partial transcript"],
  acting: ["Saving your note", "Just a moment."],
  responding: ["Lima is the capital of Peru.", "A quick answer, right where you are."],
  error: ["Didn't catch that — try again.", "Try again when you're ready."],
};

function previewModel(state: IslandState): IslandViewModel {
  const [primaryText, secondaryText] = PREVIEW_CONTENT[state] ?? [];

  return defaultViewModel(state, primaryText, secondaryText);
}

export function StatePreview({ selectedState, onSelect }: StatePreviewProps) {
  return (
    <aside className="island-preview" aria-label="Island state preview">
      <p className="island-preview__title">Preview visual states</p>
      <div className="island-preview__controls" role="group" aria-label="Choose Island state">
        {ISLAND_STATES.map((state) => (
          <button
            key={state}
            type="button"
            className="island-preview__button"
            aria-pressed={selectedState === state}
            aria-label={`Show ${state} state`}
            onClick={() => onSelect(previewModel(state))}
          >
            {state}
          </button>
        ))}
      </div>
    </aside>
  );
}
