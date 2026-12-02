# Island

Island is a Windows desktop assistant built with Tauri v2, React, TypeScript, and Rust. Hold **Ctrl+Space**, speak, and Island routes the request to local tools or your own cloud provider. Speech-to-text runs through the bundled `stt-worker` process. A first-run setup wizard collects your keys and stores them in **Windows Credential Manager**; they are never written to `.env` or a database.

## Specifications

| Area | Current build |
| --- | --- |
| Platform | Windows 10/11, x64 |
| Shell | Tauri v2 (2.12.x) |
| UI | React 19, TypeScript 5.9, Vite 6 |
| Native | Rust 2021 (MSVC toolchain) |
| Hotkey | `Ctrl+Space` push-to-talk (key down starts, key up submits) |
| STT | Gnani cloud API, `en-IN`, sidecar worker over a local socket |
| LLM | OpenAI-compatible chat completions; Groq by default |
| Default Gnani endpoint | `https://api.vachana.ai/stt/v3` |
| Default LLM endpoint | `https://api.groq.com/openai/v1/chat/completions` |
| Default model | `openai/gpt-oss-20b` |
| Secrets | Windows Credential Manager, service `Island` |
| Settings file | `%LOCALAPPDATA%\Island\settings.json` (no keys) |
| Notes | `%LOCALAPPDATA%\Island\notes.sqlite3` |
| Packaging | Per-user NSIS installer + uninstaller |
| Signing | Self-signed certificate for testers |
| Theme | Black background, cream primary, blue sparing accent |

## How the app works

- Ctrl+Space starts recording and key release submits the finished audio clip.
- The microphone is captured in the native Rust process; the API key never enters the webview.
- Native capture streams 16 kHz mono PCM to the worker; Gnani receives a WAV clip when recording stops.
- Gnani is the only speech-to-text provider and the API language is `en-IN`.
- Questions and drafts use any OpenAI-compatible provider. The default is Groq with `openai/gpt-oss-20b`.
- Settings can turn cloud answers off. App launching, notes, timers, clipboard and screen reading keep working locally; questions and drafts return a clear message until cloud is turned back on.
- Recordings under 300 ms are discarded and clips longer than 60 seconds are rejected.
- Agent routing metrics are appended locally to `%LOCALAPPDATA%\Island\logs\agent-utterances.jsonl`.
- Set `ISLAND_STT_LOG_TRANSCRIPTS=1` to print transcript text and pipeline diagnostics in the terminal.

## First run and settings

On a freshly installed build, the first launch opens **Island Settings** in a separate window. The four-step wizard:

1. Checks that Windows can see a microphone.
2. Collects the Gnani key and, optionally, the LLM key. Cloud answers are on by default.
3. Runs optional **Test voice** and **Test cloud** connection checks.
4. Shows a “Try this command” tutorial and the privacy disclosure: *OCR pixels stay local; text is masked before any cloud call.*

After setup, open the same window from the tray menu (**Settings**). It exposes the Gnani endpoint and key, the LLM endpoint, model and key, the cloud on/off toggle, microphone status, and **Test connection** for each provider.

Installed builds start with Windows by default so Island stays available in the background. Turn **Start Island on Windows login** off under **Startup** in Settings if you do not want that. Development runs never open Settings automatically and never register a debug binary to start with Windows; use the tray menu or the Settings shortcut instead.

- Get a Gnani key at <https://app.gnani.ai/voice/api-keys>.
- Get a Groq key at <https://console.groq.com/keys>.
- Secrets live in Windows Credential Manager under the service name `Island` (`gnani-api-key` and `llm-api-key`). `settings.json` stores only endpoints, the model name, the cloud toggle and the onboarding flag.
- API keys are reported to the webview as “saved” or “not saved”, never as text.
- Endpoints must be HTTPS. Plain HTTP and malformed URLs are rejected.

### Developer environment fallback

`.env` is a convenience for development only. If no key is stored in Credential Manager, the app falls back to `GNANI_API_KEY`, `OPENAI_API_KEY`, `OPENAI_MODEL` and `OPENAI_CHAT_COMPLETIONS_URL` from the environment. Do not ship a shared provider key in a public desktop build.

## Data and privacy

| Data | Location |
| --- | --- |
| API keys | Windows Credential Manager, service `Island` |
| Endpoints, model, cloud toggle, onboarding flag | `%LOCALAPPDATA%\Island\settings.json` |
| Notes | `%LOCALAPPDATA%\Island\notes.sqlite3` |
| Start Menu app cache | `%LOCALAPPDATA%\Island\app-index.db` (SQLite) |
| Routing metrics | `%LOCALAPPDATA%\Island\logs\agent-utterances.jsonl` |
| Transcripts and Laya decisions | `%LOCALAPPDATA%\Island\logs\laya-decisions.jsonl` |
| Per-step plan timings | `%LOCALAPPDATA%\Island\logs\plan-steps.jsonl` |
| Stage timings and router hit rate | `%LOCALAPPDATA%\Island\logs\telemetry.jsonl` |

Outbound data:

- Audio clips go only to the configured Gnani endpoint for transcription.
- For LLM-routed requests: the final transcript, minimal context (timestamp, window title), session history, and masked screen or clipboard text when requested.
- Screen pixels never leave the machine. Windows OCR runs locally, and text is masked before the model sees it.
- Emails become `[email]`, phone numbers `[phone]`, 16-digit card numbers `[credit_card]`, other long numbers `[number]`, and names, addresses, passwords and tokens are masked as well. The pill reports how many details were hidden.
- No audio, raw pixels, or keys are logged. Transcripts and routing decisions are written only to the local `logs` folder.

## Safety model

- **No arbitrary shell or path execution.** `app.launch` only opens apps found in the Start Menu or the built-in allowlist; unknown names are refused.
- **Focus verification.** Island checks the target window before typing and does not type into Excel.
- **Real Excel writes.** `excel.open` and `excel.write` use COM, never keystrokes. Every written cell is read back, so a reported success means the sheet changed.
- **Browser actions stay on the page.** `browser.read_page`, `browser.scroll` and `browser.click` act on the visible browser window only. Reading uses the page's accessibility text first and on-device Windows OCR second; clicking only matches a link or button whose accessible name, or an OCR word box, matches the request.
- **Approval for destructive actions.** Deleting a note, overwriting the clipboard, and cancelling a timer wait up to 30 seconds for **Do it**.
- **Undo covers the rest.** App launches, typing and Excel writes are reversible through the 5-second undo token, so everyday commands do not stop for a confirmation.
- **Keys stay native.** Secrets are read only in the Rust process and never returned to the webview.

## Project layout

| Path | Purpose |
| --- | --- |
| `src/app/` | React application root and native Settings-event handling. |
| `src/features/island/` | State model, Island UI, styles, preview controls, geometry, and tests. |
| `src/features/settings/` | Settings window, first-run onboarding, shared controls, styles, and tests. |
| `src/platform/` | Small frontend adapters for Tauri APIs. |
| `src-tauri/src/` | Rust entry point, tray, window lifecycle, settings store, orchestrator, tools and commands. |
| `src-tauri/capabilities/` | Explicit Tauri permissions for events, windows, settings commands and drag actions. |
| `src-tauri/tauri.conf.json` | Desktop windows, build, NSIS bundle and sidecar resource configuration. |
| `audio-engine/` | Microphone capture and 16 kHz mono resampling. |
| `laya-engine/` | Intent classification worker and decision logging. |
| `stt-protocol/` | Shared sidecar message types. |
| `stt-worker/` | Gnani STT sidecar binary. |
| `scripts/` | Production-bundle verification and Windows signing scripts. |
| `docs/` | Tester install guide, installer verification, and design notes. |

## Prerequisites

Use Windows 10 or 11 x64 with:

- A current Node.js LTS release and npm.
- Rust with the MSVC host toolchain.
- Visual Studio 2022 Build Tools with the C++ desktop workload. The Microsoft linker must be available in your shell.
- Microsoft Edge WebView2 Runtime, which most supported Windows installations already include. The NSIS bootstrapper installs it when missing.
- Microsoft Excel (desktop) to use the spreadsheet commands.
- Windows SDK (`signtool.exe`) only if you build the signed installer. The signing script runs with either Windows PowerShell or PowerShell 7.

Open a Developer PowerShell for Visual Studio when running native commands. It loads the MSVC compiler and linker environment that Tauri needs.

## Install and run

Install JavaScript dependencies:

```powershell
npm install
```

Run the web test suite and production web build:

```powershell
npm run test
npm run build
npm run verify:production-bundle
```

Start the desktop app in development mode:

```powershell
npm run tauri dev
```

Run the development state picker to inspect the Island states:

```powershell
npm run dev:preview
```

For browser-only work, start Vite on port 1420 with:

```powershell
npm run dev
```

## Build a release binary and installer

Create an optimized Windows executable and an NSIS installer with:

```powershell
npm run tauri build
```

The build first compiles `stt-worker.exe` in release mode, then bundles it as a Tauri resource. Outputs:

```text
src-tauri\target\release\Island.exe
src-tauri\target\release\bundle\nsis\Island_0.1.0_x64-setup.exe
```

The installer is per-user, includes an uninstaller, and installs under `%LOCALAPPDATA%\Island`. Testers should follow [docs/tester-install.md](docs/tester-install.md); it covers SmartScreen, trusting the self-signed certificate, and uninstalling. The hashes, signature details, bundle contents and smoke-test results for the current build are in [docs/installer-verification.md](docs/installer-verification.md).

### Sign the build

The tester group uses a self-signed code-signing certificate. The script creates the certificate once, signs the app and installer, exports the public `.cer`, and verifies the result:

```powershell
npm run sign
```

Or call the script directly to sign a specific file and export a PFX for other build machines:

```powershell
pwsh ./scripts/sign-windows.ps1 `
  -Path "src-tauri/target/release/bundle/nsis/Island_0.1.0_x64-setup.exe" `
  -PfxPath "artifacts/island-tester.pfx"
```

Sign after `npm run tauri build`. A self-signed signature still shows a SmartScreen warning until each tester trusts the certificate; the tester guide explains how.

## Tests

Web tests and the production type-check/build:

```powershell
npm run test
npm run build
```

Run the Rust suite from a Developer PowerShell:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
```

Four environment tests are ignored by default because they touch the real machine:

- The Excel COM smoke test, which starts a real Excel instance.
- Two screen-capture/OCR tests.
- The Start Menu scan test.

Run the Excel one when you change the Excel tool:

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --lib tools::excel::platform::smoke_writes_reads_back_and_quits_its_own_instance -- --ignored
```

## Demo mode (for showcasing)

Press **Ctrl+D** to toggle demo mode. The pill grows into a panel and the window resizes to fit it; press Ctrl+D again to return to the small pill.

- **Demo transcript input:** Type a spoken command (e.g. `"Note: buy milk and eggs"`, `"Open Chrome"`, `"Type cheap flights in Chrome"`, `"Summarise the email on my clipboard"`, `"What's the capital of Peru?"`) and press Enter. The text bypasses STT and goes straight through the Laya pipeline (Tier 0 → Tier 1 → Tier 2), so you can demonstrate the full flow without speaking.
- **Diagnostics overlay:** Shows the health of every component in the three-tier pipeline — rules engine, classifier backend, bounded planner, tools, privacy masking, timer backend, Excel backend, undo, approval, STT provider, and LLM configuration. It also reports the p50 latency budget and router hit rate. Use this to verify each tier is in place before a demo. Tiers are a backend concern; the pill itself only shows what Island is doing.
- **Approval:** Destructive actions (delete a note, overwrite the clipboard, delete a timer) are held for 30 seconds. The pill asks "Can I do that?" and shows **Do it** / **No**; the action runs only after **Do it**.

Timers are created and started in the **Windows Clock app** (the same approach Siri and Google Assistant use). If Clock automation is unavailable, Island falls back to its own in-process timer. Asking to delete or cancel a timer removes the newest Clock timer.

`app.launch` opens any app installed on this PC. Island scans the Start Menu and the uninstall registry at startup, merges Start Menu shortcuts, and caches the result in SQLite, so names do not need to be hard-coded. Notepad, Calculator, the default browser, Chrome, Brave, Edge, Firefox, File Explorer, Clock, Settings (including "system settings"), Camera, Task Manager and Paint keep their special handling and aliases. Speech-to-text spacing and common typos are tolerated (`"note pad"` opens Notepad; `"google chrome"` opens Chrome; `"vs code"` opens Visual Studio Code; `"anti-gravity"` finds Antigravity; `"freebuf"` finds Freebuff). Exact and strong matches open immediately. An ambiguous name shows ranked chips (up to five) and accepts either a tap or a spoken reply such as `"choice number one"` or `"the second one"`. If the app is already running, Island focuses the open window instead of starting a second copy. `app.close` closes a running app (Windows still prompts to save unsaved work), and `browser.close_tab` closes the current browser tab. `search.web` opens a Google search in the default browser. `keyboard.type` focuses the named app, or the app used in the previous turn, and types on your behalf, so `"Type cheap flights in Chrome"` and `"Write hello world on the opened notepad"` both work. Multi-line text and generated code are pasted through the clipboard, so an editor's auto-indent and auto-closing brackets cannot mangle them.

`browser.read_page`, `browser.scroll` and `browser.click` act on the page in the current browser. `read_page` returns the visible text, `scroll` moves the page up or down, and `click` follows a link by its visible text or by 1-based position (`"click the first link"`, `"click Docs"`). Island uses Windows UI Automation first, so a browser that exposes a document can be read and clicked without touching the pixels. Browsers that expose only their chrome fall back to the same on-device Windows OCR used by `screen.read_text`: the page is recognised locally, and a click lands on the centre of the matching word and is verified by the window title. Say `"Read this page"`, `"What's on this page?"`, `"Scroll down"` or `"Click the second result"`. For a compound request such as `"search for Rust lifetimes and read the results"`, the planner runs `search.web` and then `browser.read_page` and answers from the returned text.

`screen.read_text` reads the text in a window. Island captures the window, then runs the built-in Windows OCR engine on the pixels. Capture and OCR run on this PC, so the pixels never leave the machine. The text is masked like a clipboard result before the model sees it, and the pill shows only the window name and the character count. Say `"Read my screen"` or `"What does this email say?"`. You can also name a window, for example `"Read the Chrome window"`. The tool fails when the screen is locked, when the window is minimized, or when the window protects its content. OCR also picks up window chrome, such as the title bar and the line and column counter. If Windows has no OCR language pack, Island asks you to add one in Settings.

`excel.open` and `excel.write` drive Microsoft Excel through COM. Island does not send keystrokes to Excel. Say `"Create a new workbook in Excel"` to open a workbook. Island reuses the Excel instance that is already running and creates a workbook only when Excel has none. Say `"Put this table in Excel: item and qty, pens 3, paper 12"` and the model calls `excel.write`. The tool writes text and numbers, never formulas. It reads every written cell back, so a reported success means the sheet really changed. You can name a start cell, such as `"starting at B2"`, and a sheet. Island does not save the file. Save the workbook yourself.

**Privacy:** every transcript and tool result is masked before it is sent to the LLM. Email addresses become `[email]`, phone numbers `[phone]`, and long card-like numbers `[number]`. The pill reports how many details were hidden. To summarise mail, copy the message, then say `"Summarise the email on my clipboard"`; the model calls `clipboard.read` and only ever sees the masked text.

A short demo run:

1. `Open note pad` → Notepad opens.
2. `Write hello world on the opened notepad` → Island reuses that window and types.
3. `Open Chrome` then `Type cheap flights in Chrome` → Chrome opens and Island types.
4. `Set a timer for 5 minutes` → timer starts in Clock; `Delete the recent timer` asks first, so tap **Do it** within 30 seconds and the Clock timer is removed.
5. `Close Chrome` → Chrome closes; `Close the browser tab` closes just the current tab.
6. `Count down three minutes for pasta` → not matched by rules, so the LLM picks `timer_set` and Clock starts it.
7. Copy an email, say `Summarise the email on my clipboard` → the pill shows how many details were masked.
8. Keep a document open, say `Read my screen` → the pill reports the window name and the character count, then answers from the text.
9. `Create a new workbook in Excel` → Excel opens with a new workbook.
10. `Put a small table in the sheet: item and qty, pens 3, paper 12` → Island writes the cells and reads them back.
11. `Write a table of 12 in Python in the focused VS Code app` → the planner generates the code and pastes it into the editor.
12. `Search for Rust lifetimes` → results open; then `Scroll down` and `Read this page` to summarise them.
13. `Who wrote Dune?` → a short, natural answer from the LLM.
14. Open diagnostics to show tools, masking, Clock and Excel backends, the Groq endpoint, latency budgets and the router hit rate.

## Troubleshooting

If Tauri reports that it cannot find `link.exe`, open a Developer PowerShell for Visual Studio 2022 and retry. Check the installed toolchains with:

```powershell
rustup show
where.exe link
```

If port 1420 is busy, stop the existing Vite process before starting `npm run tauri dev`.

If Settings says it could not save a key, confirm Windows Credential Manager is available. The app writes entries under the service name `Island`; corporate policy can block this store. A developer `.env` key still works when Credential Manager is blocked.

If the app cannot find `stt-worker.exe` in a development build, build the worker first:

```powershell
cargo build --manifest-path stt-worker/Cargo.toml --release --bin stt-worker
```

If `npm run sign` cannot find `signtool.exe`, install the Windows SDK or run the script from a shell where the SDK is on `PATH`. The script also checks the default Windows Kits install location.

Windows SmartScreen warns about the self-signed installer. See [docs/tester-install.md](docs/tester-install.md) for the trust and install steps.

To try transcription, run the command above, hold Ctrl+Space while speaking, then release it. Check the same terminal for `[Gnani STT] Transcript: ...` and worker diagnostics. Audio is sent to Gnani for transcription.

## Documentation

| Document | Contents |
| --- | --- |
| [docs/tester-install.md](docs/tester-install.md) | Install, certificate trust, onboarding, data locations, uninstall. |
| [docs/installer-verification.md](docs/installer-verification.md) | Hashes, signature, bundle contents, smoke tests, clean-VM checklist. |
| [prd.md](prd.md) | Product requirements, architecture and locked decisions. |
