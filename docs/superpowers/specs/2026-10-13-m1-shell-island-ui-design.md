# M1 Shell + Island UI Design

## Goal

Create the Windows desktop shell for Island: a Tauri v2 application with a
floating dynamic-island interface, native tray controls, and every visual
state needed by later milestones. The result is a usable, polished shell; it
does not record audio, register shortcuts, call AI services, or persist window
placement.

## Scope and boundaries

M1 delivers these parts of the PRD:

- Tauri v2 desktop app using React and TypeScript.
- A transparent, frameless, always-on-top island window.
- The seven UI states specified in FR-8.2: `idle`, `listening`,
  `transcribing`, `thinking`, `acting`, `responding`, and `error`.
- A native tray menu with Show/Hide, Settings, and Quit actions.
- A deterministic development state preview so each state can be inspected
  without the M2 hotkey or later backend dependencies.
- Unit tests for the state model and component-level state rendering.

M1 deliberately excludes all behavior scheduled for later milestones:
global shortcuts, audio capture, STT, Laya, local tools, LLM networking,
onboarding, settings implementation, undo, click-through, monitor/DPI
persistence, and installation packaging.

## Architecture

The app has two narrow layers. The Rust/Tauri layer owns native window and
tray lifecycle concerns. It creates the island as a transparent, frameless,
always-on-top window and handles three tray actions: show/hide the island,
open a placeholder settings view, and exit cleanly. Closing the island hides
it instead of terminating the tray application.

The React layer owns presentation. A small `IslandState` union and
`IslandViewModel` map state-specific content into a single `Island`
component. Future Rust events (hotkey, STT, Laya, tools, and LLM streaming)
will only need to update this state model; they will not need to know layout
or animation details. During development, a compact state-picker panel is
available only in development builds to select every visual state and sample
content deterministically.

## UI behavior

The default appearance is a 120-by-36 pixel dark, translucent pill centred
near the top of the primary display. It has a quiet breathing accent and no
text that suggests the app is recording. On a non-idle state it expands with
a short, reduced-motion-aware transition into a readable status card. The
card uses a dark glass surface, high-contrast text, rounded corners, and a
single accent colour whose meaning is state-specific:

| State | Visible content | Accent |
| --- | --- | --- |
| `idle` | compact Island mark | neutral violet-blue |
| `listening` | listening label and animated waveform bars | blue |
| `transcribing` | dimmed partial transcript | cyan |
| `thinking` | “Thinking…” shimmer | violet |
| `acting` | tool name and progress detail | green |
| `responding` | response text area | blue |
| `error` | actionable error message | red |

The island remains draggable in M1. Position is intentionally not stored;
M8 will add monitor-aware persistence and DPI handling. The native settings
action opens a non-functional “Settings arrive in M7” placeholder rather
than exposing empty configuration controls.

## Interfaces

The frontend exports:

```ts
export type IslandState =
  | "idle"
  | "listening"
  | "transcribing"
  | "thinking"
  | "acting"
  | "responding"
  | "error";

export interface IslandViewModel {
  state: IslandState;
  primaryText?: string;
  secondaryText?: string;
}
```

`statePresentation(viewModel)` is a pure function that supplies each state’s
accessible label, accent class, and default text. `Island` accepts an
`IslandViewModel` and renders the matching visual treatment. This is the
contract later milestones use when translating backend events into UI.

The Rust layer exposes only window/tray lifecycle commands during M1. It does
not expose placeholder commands for audio or AI subsystems.

## Error handling and accessibility

An `error` model always has a human-readable primary message and optional
recovery hint. Long response and transcript text wraps within the expanded
card without changing its minimum layout. All text meets contrast needs on
the glass surface, state changes use more than colour alone, and the UI
honours `prefers-reduced-motion` by removing waveform/shimmer/size animation.
The development state picker is keyboard operable and omitted from production
builds.

## Testing and acceptance criteria

- The state model accepts precisely the seven supported states and produces
  complete presentation data for each.
- Component tests assert the appropriate label, text, and state identifier
  for all seven states, including a supplied error message and a long
  response.
- The app builds as a Windows-targeted Tauri application and launches to the
  compact idle pill.
- The tray menu can hide/show the island, open the settings placeholder, and
  quit the process.
- Development preview makes every state visibly inspectable without audio,
  hotkeys, STT, Laya, tools, or network configuration.

## Implementation constraints

- Platform: Windows 10/11 x64; M1 uses Tauri v2, Rust, React, and TypeScript.
- The island window must be transparent, frameless, always on top, and
  draggable.
- Maintain the PRD’s exact state names and microcopy: `Thinking…` and
  `Didn't catch that — try again.` are used where applicable.
- Do not add NPU, audio, cloud, storage, or installer functionality in M1.
