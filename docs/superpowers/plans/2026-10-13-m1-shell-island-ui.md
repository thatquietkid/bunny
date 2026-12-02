# M1 Shell + Island UI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Island’s first Windows desktop shell: a polished floating pill with all seven visual states and native tray controls.

**Architecture:** React owns a typed, render-only island view model and a development-only state preview. The Tauri/Rust host creates a transparent, frameless, always-on-top window and owns tray actions; it emits one event for the temporary settings view and hides instead of exiting when the island window is closed.

**Tech Stack:** Tauri v2, Rust, React, TypeScript, Vite, Vitest, React Testing Library, CSS.

**Spec:** `docs/superpowers/specs/2026-10-13-m1-shell-island-ui-design.md`

## Global Constraints

- Target Windows 10/11 x64 only; use Tauri v2, Rust, React, and TypeScript.
- The initial native window is transparent, frameless, always on top, non-resizable, and draggable.
- Keep exactly these UI states: `idle`, `listening`, `transcribing`, `thinking`, `acting`, `responding`, and `error`.
- Use the PRD microcopy `Thinking…` and `Didn't catch that — try again.` where it applies.
- Do not add hotkeys, audio, STT, Laya, local tools, cloud calls, storage, window persistence, click-through, undo, onboarding, or installer behavior in M1.
- Production builds omit development preview controls and honour `prefers-reduced-motion`.

## Review Focus

- An unknown value received from a future backend event must never render as a valid Island state; Task 2 tests the state guard.
- An error without supplied text must show the PRD recovery copy; Task 2 tests its default presentation.
- A long LLM-like response must wrap inside the response card instead of overflowing horizontally; Task 3 tests the response markup and CSS rule.
- Motion-sensitive users must receive a usable static interface; Task 3 tests the reduced-motion rule is present for the animated selectors.
- The development state picker must not ship in a production bundle; Task 3 tests preview gating with production environment data.

---

### Task 1: Establish the Tauri + React project foundation

**Files:**
- Create: `package.json`
- Create: `.gitignore`
- Create: `tsconfig.json`
- Create: `vite.config.ts`
- Create: `vitest.config.ts`
- Create: `index.html`
- Create: `src/main.tsx`
- Create: `src/app/App.tsx`
- Create: `src/test/setup.ts`
- Create: `src/app/App.test.tsx`
- Create: `src-tauri/Cargo.toml`
- Create: `src-tauri/build.rs`
- Create: `src-tauri/tauri.conf.json`
- Create: `src-tauri/icons/icon.svg`
- Create: generated icon files in `src-tauri/icons/`
- Create: `src-tauri/src/main.rs`
- Create: `src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: no application interfaces; this task establishes build and test entry points.
- Produces: `App`, a React root, `npm run test`, `npm run build`, `npm run tauri dev`, and a Tauri v2 host for the later state and tray tasks.

- [ ] **Step 1: Add the first failing React smoke test**

Create `src/app/App.test.tsx` before implementing `App`:

```tsx
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App";

describe("App", () => {
  it("renders the Island application landmark", () => {
    render(<App />);

    expect(screen.getByRole("main", { name: "Island" })).toBeInTheDocument();
  });
});
```

- [ ] **Step 2: Configure the web project and demonstrate the test fails**

Create the initial Vite/Vitest configuration with React, jsdom, and
`src/test/setup.ts` importing `@testing-library/jest-dom/vitest`. Add these
scripts to `package.json`:

```json
{
  "scripts": {
    "dev": "vite",
    "build": "tsc --noEmit && vite build",
    "test": "vitest run",
    "test:watch": "vitest",
    "tauri": "tauri"
  }
}
```

Install the declared React, Tauri API, Vite, Vitest, TypeScript, jsdom, and
Testing Library dependencies with:

```powershell
npm install @tauri-apps/api@^2 react@^19 react-dom@^19
npm install -D @tauri-apps/cli@^2 @testing-library/jest-dom@^6 @testing-library/react@^16 @types/react@^19 @types/react-dom@^19 @vitejs/plugin-react@^4 jsdom@^25 typescript@^5 vite@^6 vitest@^3
```

Create `.gitignore` containing `node_modules/`, `dist/`, and `src-tauri/target/`.
Create a simple, original Island SVG in `src-tauri/icons/icon.svg`, then use
the installed Tauri CLI to generate the Windows and PNG icon files consumed by
the Tauri configuration:

```powershell
npx tauri icon src-tauri/icons/icon.svg
```

Then run:

```powershell
npm run test
```

Expected: FAIL because `src/app/App.tsx` does not yet export `App`.

- [ ] **Step 3: Implement the minimal React root**

Create `src/app/App.tsx` and `src/main.tsx`:

```tsx
// src/app/App.tsx
export function App() {
  return <main aria-label="Island">Island</main>;
}

// src/main.tsx
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";

createRoot(document.getElementById("root")!).render(
  <StrictMode><App /></StrictMode>,
);
```

Create `index.html` with a `div#root` and module script pointing to
`/src/main.tsx`.

- [ ] **Step 4: Configure the native host and verify the foundation**

Create `src-tauri/Cargo.toml` with a `tauri` v2 dependency using the
`tray-icon` feature, `tauri-build` in build dependencies, and the standard
`staticlib`, `cdylib`, and `rlib` library crate types. Create `build.rs`:

```rust
fn main() {
    tauri_build::build()
}
```

Create `src-tauri/src/main.rs`:

```rust
fn main() {
    island_lib::run();
}
```

Create `src-tauri/src/lib.rs` with an initial `run` function:

```rust
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running Island");
}
```

Configure `src-tauri/tauri.conf.json` with `beforeDevCommand: "npm run dev"`,
`devUrl: "http://localhost:1420"`, `beforeBuildCommand: "npm run build"`, and
a `main` webview window initially 120 by 36 logical pixels with
`transparent`, `decorations: false`, `alwaysOnTop: true`, `resizable: false`,
and `shadow: false`.

Set the tray icon source in the Tauri configuration to the generated
`icons/icon.ico` so the native tray never depends on a development-only asset.

Run:

```powershell
npm run test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: all commands pass.

- [ ] **Step 5: Commit the foundation**

```powershell
git add package.json package-lock.json tsconfig.json vite.config.ts vitest.config.ts index.html src src-tauri
git commit -m "chore: scaffold Island Tauri shell"
```

### Task 2: Define and test the Island state presentation contract

**Files:**
- Create: `src/features/island/model.ts`
- Create: `src/features/island/model.test.ts`
- Modify: `src/app/App.tsx`

**Interfaces:**
- Consumes: `App` from Task 1.
- Produces: `IslandState`, `IslandViewModel`, `isIslandState`,
  `defaultViewModel`, and `statePresentation`, consumed by the island
  component and later backend-event adapters.

- [ ] **Step 1: Write failing state-contract tests**

Create `src/features/island/model.test.ts`:

```ts
import { describe, expect, it } from "vitest";
import {
  ISLAND_STATES,
  defaultViewModel,
  isIslandState,
  statePresentation,
} from "./model";

describe("Island state model", () => {
  it("recognises exactly the seven supported state names", () => {
    expect(ISLAND_STATES).toEqual([
      "idle", "listening", "transcribing", "thinking",
      "acting", "responding", "error",
    ]);
    expect(isIslandState("responding")).toBe(true);
    expect(isIslandState("recording")).toBe(false);
  });

  it("uses the PRD recovery message for a blank error", () => {
    expect(statePresentation(defaultViewModel("error")).primaryText)
      .toBe("Didn't catch that — try again.");
  });

  it("preserves supplied response text", () => {
    const model = defaultViewModel("responding", "Peru's capital is Lima.");
    expect(statePresentation(model).primaryText).toBe("Peru's capital is Lima.");
  });
});
```

- [ ] **Step 2: Run the tests to confirm they fail**

```powershell
npm run test -- src/features/island/model.test.ts
```

Expected: FAIL because `./model` does not exist.

- [ ] **Step 3: Implement the typed model and presentation defaults**

Create `src/features/island/model.ts` with a readonly state tuple, its union,
a runtime type guard, and a complete presentation record:

```ts
export const ISLAND_STATES = [
  "idle", "listening", "transcribing", "thinking",
  "acting", "responding", "error",
] as const;

export type IslandState = (typeof ISLAND_STATES)[number];

export interface IslandViewModel {
  state: IslandState;
  primaryText?: string;
  secondaryText?: string;
}

export function isIslandState(value: unknown): value is IslandState {
  return typeof value === "string" && ISLAND_STATES.includes(value as IslandState);
}
```

Define `defaultViewModel(state, primaryText?, secondaryText?)` and a
`statePresentation(model)` record that gives every state an accessible label,
accent token, default primary text, and default secondary text. Use
`Thinking…` for `thinking` and `Didn't catch that — try again.` for `error`.
Update `App` to construct `defaultViewModel("idle")`; do not introduce
hard-coded display strings outside the model.

- [ ] **Step 4: Run the model suite and full web checks**

```powershell
npm run test -- src/features/island/model.test.ts
npm run test
npm run build
```

Expected: all commands pass.

- [ ] **Step 5: Commit the state contract**

```powershell
git add src/app/App.tsx src/features/island/model.ts src/features/island/model.test.ts
git commit -m "feat: add Island state presentation model"
```

### Task 3: Build the visual Island states and development preview

**Files:**
- Create: `src/features/island/Island.tsx`
- Create: `src/features/island/Island.css`
- Create: `src/features/island/StatePreview.tsx`
- Create: `src/features/island/preview.ts`
- Create: `src/features/island/Island.test.tsx`
- Create: `src/features/island/preview.test.ts`
- Modify: `src/app/App.tsx`
- Modify: `src/test/setup.ts`

**Interfaces:**
- Consumes: `IslandViewModel`, `ISLAND_STATES`, and `statePresentation` from Task 2.
- Produces: `Island`, `StatePreview`, and `isPreviewEnabled`, which render M1’s UI states without M2+ dependencies.

- [ ] **Step 1: Write failing component and preview tests**

Create `src/features/island/Island.test.tsx` with parameterised state checks:

```tsx
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { Island } from "./Island";
import { defaultViewModel, type IslandState } from "./model";

describe("Island", () => {
  it.each<IslandState>([
    "idle", "listening", "transcribing", "thinking",
    "acting", "responding", "error",
  ])("renders the %s state", (state) => {
    render(<Island model={defaultViewModel(state)} />);

    expect(screen.getByTestId("island")).toHaveAttribute("data-state", state);
  });

  it("renders a long response in the response region", () => {
    const response = "A concise answer ".repeat(40);
    render(<Island model={defaultViewModel("responding", response)} />);

    expect(screen.getByTestId("island-primary-text")).toHaveTextContent(response);
  });

  it("includes the reduced-motion override for animated elements", async () => {
    const styles = await import("./Island.css?raw");

    expect(styles.default).toContain("prefers-reduced-motion: reduce");
    expect(styles.default).toContain(".island__wave-bar");
    expect(styles.default).toContain("animation: none");
  });
});
```

Create `src/features/island/preview.test.ts`:

```ts
import { describe, expect, it } from "vitest";
import { isPreviewEnabled } from "./preview";

describe("isPreviewEnabled", () => {
  it("requires both a development build and explicit preview flag", () => {
    expect(isPreviewEnabled({ DEV: true, VITE_ISLAND_PREVIEW: "true" })).toBe(true);
    expect(isPreviewEnabled({ DEV: false, VITE_ISLAND_PREVIEW: "true" })).toBe(false);
    expect(isPreviewEnabled({ DEV: true, VITE_ISLAND_PREVIEW: undefined })).toBe(false);
  });
});
```

- [ ] **Step 2: Run the targeted tests to confirm they fail**

```powershell
npm run test -- src/features/island/Island.test.tsx src/features/island/preview.test.ts
```

Expected: FAIL because the visual and preview modules do not exist.

- [ ] **Step 3: Implement the Island card, state picker, and responsive native sizing**

Create `Island.tsx` with a `role="status"`, `aria-live="polite"`,
`data-testid="island"`, and `data-state={model.state}`. It must render a
compact mark only for `idle`, waveform bars for `listening`, a dimmed partial
for `transcribing`, a shimmer status for `thinking`, an action detail for
`acting`, response content for `responding`, and an error treatment for
`error`. Put an empty `data-tauri-drag-region` attribute on a non-interactive
`.island__drag-handle` element only; keep preview buttons outside that handle.

Create `preview.ts`:

```ts
export interface PreviewEnvironment {
  DEV: boolean;
  VITE_ISLAND_PREVIEW?: string;
}

export function isPreviewEnabled(environment: PreviewEnvironment): boolean {
  return environment.DEV && environment.VITE_ISLAND_PREVIEW === "true";
}
```

Create `StatePreview.tsx` from `ISLAND_STATES`; it renders a labelled group
of buttons and calls `onSelect(defaultViewModel(state))` for the selected
state. In `App`, hold the model in `useState`, render `StatePreview` only
when `isPreviewEnabled(import.meta.env)` is true, and use the Tauri window API
only when `isTauri()` is true to resize the native window:

```ts
const size = preview ? [480, 460] : model.state === "idle" ? [120, 36] : [480, 224];
await getCurrentWindow().setSize(new LogicalSize(...size));
```

Add `dev:preview` as `cross-env VITE_ISLAND_PREVIEW=true tauri dev` and add
`cross-env` as a development dependency. This mode gives a developer a
resized native window and an accessible picker for every state; production
builds have neither.

Write `Island.css` with the dark glass surface, state-specific accent CSS
custom properties, smooth expanded-card transition, responsive text wrapping
(`overflow-wrap: anywhere`), and the following reduced-motion safety rule:

```css
@media (prefers-reduced-motion: reduce) {
  .island,
  .island__wave-bar,
  .island__thinking-indicator {
    animation: none;
    transition: none;
  }
}
```

- [ ] **Step 4: Make the visual suite pass and inspect each state**

Run:

```powershell
npm run test -- src/features/island/Island.test.tsx src/features/island/preview.test.ts
npm run test
npm run build
npm run dev:preview
```

Expected: automated checks pass. With the preview window open, select each of
the seven states and verify: idle is visually compact; listening shows motion;
transcribing shows dimmed text; thinking uses the exact microcopy; acting has
a clear status; responding wraps long text; and error shows the recovery
copy. Enable Windows Reduce Motion, reload the preview, and verify that its
waveform, shimmer, and resize transitions are static.

- [ ] **Step 5: Commit the UI states and preview**

```powershell
git add package.json package-lock.json src/app/App.tsx src/features/island src/test/setup.ts
git commit -m "feat: build Island visual states"
```

### Task 4: Add native tray and Island window lifecycle

**Files:**
- Create: `src-tauri/src/tray.rs`
- Modify: `src-tauri/src/lib.rs`
- Modify: `src/app/App.tsx`
- Modify: `src/app/App.test.tsx`
- Create: `src/platform/nativeEvents.ts`

**Interfaces:**
- Consumes: Tauri host from Task 1 and UI state setter from Task 3.
- Produces: native `toggle-island`, `open-settings`, and `quit` tray actions; frontend handling of the `island://open-settings` event.

- [ ] **Step 1: Write failing tray action tests**

Start `src-tauri/src/tray.rs` with the action identifiers and tests:

```rust
#[cfg(test)]
mod tests {
    use super::TrayAction;

    #[test]
    fn recognises_every_supported_menu_id() {
        assert_eq!(TrayAction::from_menu_id("toggle-island"), Some(TrayAction::ToggleIsland));
        assert_eq!(TrayAction::from_menu_id("open-settings"), Some(TrayAction::OpenSettings));
        assert_eq!(TrayAction::from_menu_id("quit"), Some(TrayAction::Quit));
    }

    #[test]
    fn ignores_unknown_menu_ids() {
        assert_eq!(TrayAction::from_menu_id("unexpected"), None);
    }
}
```

Extend `src/app/App.test.tsx` with a mockable `subscribeToOpenSettings`
adapter and prove the frontend applies the Settings view model when its
callback fires:

```tsx
vi.mock("../platform/nativeEvents", () => ({
  subscribeToOpenSettings: vi.fn(),
}));

it("shows the M7 settings message when the native event arrives", async () => {
  let callback: (() => void) | undefined;
  vi.mocked(subscribeToOpenSettings).mockImplementation(async (listener) => {
    callback = listener;
    return () => undefined;
  });
  render(<App />);

  await waitFor(() => expect(callback).toBeTypeOf("function"));
  callback!();

  expect(await screen.findByText("Settings arrive in M7.")).toBeVisible();
});
```

Define `subscribeToOpenSettings(listener)` in `src/platform/nativeEvents.ts`;
the production implementation wraps Tauri’s `listen("island://open-settings",
listener)` and returns its unsubscribe function. The test mocks this local
adapter instead of mocking a Tauri package directly.

- [ ] **Step 2: Run the Rust test to confirm it fails**

Add `mod tray;` to `src-tauri/src/lib.rs` so the test module is compiled,
then run both new test files:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml tray
npm run test -- src/app/App.test.tsx
```

Expected: FAIL because `TrayAction` and `subscribeToOpenSettings` are missing.

- [ ] **Step 3: Implement tray actions and hide-on-close lifecycle**

Implement `TrayAction` with `ToggleIsland`, `OpenSettings`, and `Quit`, plus
`from_menu_id(&str) -> Option<TrayAction>`. Build menu items with ids
`toggle-island`, `open-settings`, and `quit`. In `install_tray`, use
`TrayIconBuilder` and route menu events as follows:

```rust
match TrayAction::from_menu_id(event.id.as_ref()) {
    Some(TrayAction::ToggleIsland) => toggle_island(app),
    Some(TrayAction::OpenSettings) => emit_open_settings(app),
    Some(TrayAction::Quit) => app.exit(0),
    None => {}
}
```

`toggle_island` must call `hide()` if the main window is visible; otherwise it
must call `show()` and `set_focus()`. `emit_open_settings` must show/focus the
main window and emit `island://open-settings` to it. In `lib.rs`, call
`install_tray` inside `Builder::setup`, and intercept `WindowEvent::CloseRequested`
to call `api.prevent_close()` then hide the window.

Create `src/platform/nativeEvents.ts` and have `App.tsx` register its listener
in `useEffect`; on `island://open-settings`, set the model to:

```ts
defaultViewModel("acting", "Settings", "Settings arrive in M7.")
```

Dispose the listener in the effect cleanup so hot reloading does not create
duplicate reactions. The local adapter must return a no-op unsubscribe outside
a Tauri runtime so browser-based tests and the Vite preview can render safely.

- [ ] **Step 4: Verify tests, build, and the native tray manually**

Run:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
npm run test
npm run build
npm run tauri dev
```

Expected: all automated checks pass. In the launched app, verify the compact
idle pill is transparent, frameless, always on top, and draggable. Use the
tray menu to hide and show it, choose Settings and confirm the M7 message is
visible, close the island window and confirm it hides while the tray remains,
then use Quit and confirm the process exits.

- [ ] **Step 5: Commit the native lifecycle**

```powershell
git add src-tauri/src/lib.rs src-tauri/src/tray.rs src/app/App.tsx src/app/App.test.tsx src/platform/nativeEvents.ts
git commit -m "feat: add Island tray and window lifecycle"
```

### Task 5: Final M1 regression verification

**Files:**
- Modify: `docs/superpowers/specs/2026-10-13-m1-shell-island-ui-design.md` only if test results reveal a specification defect.

**Interfaces:**
- Consumes: the completed native shell, state model, visual components, and tray actions from Tasks 1–4.
- Produces: evidence that the M1 acceptance criteria are met without including M2+ scope.

- [ ] **Step 1: Run the full automated verification set**

```powershell
npm run test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml
git diff --check
git status --short
```

Expected: every test/build command passes, whitespace validation is clean,
and only intentionally uncommitted user-owned files appear in status.

- [ ] **Step 2: Perform the M1 manual acceptance pass**

Launch `npm run dev:preview`, inspect all seven states, then launch
`npm run tauri dev` and verify initial geometry, transparency, always-on-top
behavior, dragging, tray Show/Hide, Settings feedback, close-to-tray, and
Quit. Record any failures in the task log and fix them in the owning task
before continuing.

- [ ] **Step 3: Confirm milestone boundaries**

Search the changed implementation for out-of-scope dependencies and behavior:

```powershell
rg -n "cpal|sherpa|laya|openai|keyring|rusqlite|global-shortcut|clipboard|undo|click-through" src src-tauri package.json
```

Expected: no results. Do not introduce a commit solely for a clean verification run.
