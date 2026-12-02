# Kabir: Ctrl+Space hotkey conflict regression

Run this fixed checklist whenever `src-tauri/src/hotkeys.rs`, shortcut plugin
configuration, or session edge handling changes. These are manual OS-level
checks because another application's foreground/focus behavior cannot be
established by the Rust unit tests. Record the OS/app version and observed
result each time.

## Preconditions

- Close prior app instances and launch the current build.
- Confirm the app reports no Ctrl+Space registration error.
- Keep the app visible for session status and logs.
- If another app already owns Ctrl+Space, record the conflict and confirm the
  app surfaces “Ctrl+Space is unavailable. Another app may be using it.”

## Regression cases

| Context | Action | Expected result / observation to record |
|---|---|---|
| Desktop with no text field focused | Press and hold Ctrl+Space, then release | One session starts on press and stops on release; no toggle/repeat-created sessions. |
| Browser page, no editable field focused | Press/release Ctrl+Space | App receives the global hotkey and completes one session. |
| Browser text input or address bar | Press/release Ctrl+Space | Record whether the browser consumes it or the global app shortcut fires; verify no stuck recording. |
| Editor with Ctrl+Space completion/intellisense binding | Press/release Ctrl+Space | Record which app receives the key; verify any resulting app session still stops on release. |
| Terminal/IDE terminal with Ctrl+Space binding | Press/release Ctrl+Space | Record target behavior and ensure no stuck recording. |
| Ctrl+Space, then Esc while recording | Press Ctrl+Space, press Esc, release Ctrl+Space | Session cancels/discards; no final transcript is submitted. |
| Ctrl+Space, then omit key-up | Press Ctrl+Space and leave it held / release outside app focus | 60-second watchdog returns the session to idle; verify no permanent recording state. |
| Rapid repeat | Press/release Ctrl+Space rapidly 5 times | Each valid press/release pair produces at most one session; inspect errors and duplicate starts. |
| Conflicting global-shortcut owner | Register/use Ctrl+Space in another app, then launch this app | Registration conflict is surfaced; no silent false claim that capture is active. |

For each context, record: date/time, OS build, application/version, app commit,
whether the target app or this app received Ctrl+Space, session id/log excerpt,
and PASS/FAIL. “Where it fires and where it does not” is an observed result
for the specific OS/application versions, not a cross-platform guarantee.

## Run record

```text
Date/time:
Windows version/build:
App commit:
Foreground app/version/context:
Target received Ctrl+Space (yes/no/unclear):
App session/log result:
Result (PASS / FAIL):
Evidence path / issue:
```
