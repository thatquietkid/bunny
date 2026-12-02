# Installer verification — 0.1.0

Recorded on 2026-11-08 for the signed tester build produced by `npm run tauri build`.

## Build artifacts

| File | Size | SHA-256 |
| --- | --- | --- |
| `src-tauri/target/release/Island.exe` | 19,977,856 bytes | `D6D3AA79DD2E2059046A5FFDDD39B365B5D2C76651D27AC6AB2E19CFDAEF1986` |
| `src-tauri/target/release/stt-worker.exe` | 3,664,896 bytes | `172C9092F71861118C53621484D6721896FD5950522CAEA93C92FE484C7812EE` |
| `src-tauri/target/release/bundle/nsis/Island_0.1.0_x64-setup.exe` | 6,419,856 bytes | `AAC89F2F2776BC40DA78B2B98CEE88BC68887B576673953D63E4B72E3AB98852` |
| `src-tauri/target/release/bundle/nsis/Island-tester-certificate.cer` | 1,040 bytes | `3136B17A5FFE1B6D0113DC2FD56938B8A294D7EDD0DFC1D9A05879B5036B33AF` |

`Island.exe` and the installer are signed. `stt-worker.exe` is bundled as a resource and is not signed separately.

## Signature

| Field | Value |
| --- | --- |
| Subject | `CN=Island Tester Build` |
| Thumbprint | `FE39472E079C861B4ED4C9906C1CC64DE962427A` |
| Algorithm | SHA-256, timestamped (DigiCert timestamp service) |
| Status on the build PC | `UnknownError` |

`UnknownError` is expected: the self-signed root is not trusted on the build PC, so the chain ends at an untrusted root. The signature itself is present and the signer thumbprint matches on both files. After a tester imports `Island-tester-certificate.cer` into **Trusted Root Certification Authorities**, `Get-AuthenticodeSignature` should report `Valid`.

## Bundle contents

The NSIS installer contains:

- `Island.exe` — the Tauri application.
- `stt-worker.exe` — the Gnani STT sidecar, installed next to the app.
- `uninstall.exe` — the uninstaller.
- A Start Menu shortcut and, for silent/passive installs, a Desktop shortcut.

Installing with the default per-user mode places these files in `%LOCALAPPDATA%\Island`.

## Local smoke test (this PC)

Windows 11 Home Single Language, x64.

1. Silent install to a clean folder exited `0`.
2. The installed folder contained `Island.exe`, `stt-worker.exe` and `uninstall.exe`.
3. The app launched with an isolated `LOCALAPPDATA` and stayed running.
4. Window enumeration showed both the `Island` pill window and the `Island Settings` window on first run, so the onboarding window opens automatically.
5. The isolated data folder contained `installed-apps.json`, `notes.sqlite3`, `logs/agent-utterances.jsonl` and `logs/laya-decisions.jsonl`. No `settings.json` was written because onboarding was not completed, and no key-like text was found.
6. Silent uninstall exited `0` and removed the program files.
7. With a normal (space-free) install path, uninstall also removed the Start Menu shortcut, Desktop shortcut and the Add/Remove Programs registry entry.

A first attempt used a `/D` path containing spaces (`%TEMP%\island-smoke`). Silent uninstall removed the program files but left the two shortcuts, because the shortcut target comparison did not match the short-path form of `$INSTDIR`. Repeating the install at `C:\Users\Public\IslandSmoke` removed everything. Testers should use the default install location.

## Clean Windows VM checklist (pending)

The clean-VM run has not been completed: this machine has no Hyper-V, VMware or VirtualBox, and Windows 11 Home does not include Windows Sandbox.

Run the following on a fresh Windows 10/11 x64 VM:

- [ ] Copy `Island_0.1.0_x64-setup.exe` and `Island-tester-certificate.cer` to the VM.
- [ ] Import the certificate into **Trusted Root Certification Authorities**.
- [ ] Confirm `Get-AuthenticodeSignature` reports `Valid`.
- [ ] Run the installer and confirm SmartScreen shows the publisher, or follow the **More info → Run anyway** path.
- [ ] Confirm the app opens **Island Settings** on first run.
- [ ] Confirm the microphone check reports a device.
- [ ] Enter a Gnani key and run **Test voice**.
- [ ] Enter an LLM key and run **Test cloud**.
- [ ] Complete the **Try this command** tutorial with **Open Notepad**.
- [ ] Hold Ctrl+Space, say “open notepad”, release, and confirm Notepad opens.
- [ ] Confirm a question or draft reaches the configured cloud provider.
- [ ] Turn cloud off and confirm local actions still run.
- [ ] Restart the app and confirm it keeps the settings and does not re-run onboarding.
- [ ] Uninstall from **Settings → Apps → Installed apps**.
- [ ] Confirm program files, shortcuts and the Add/Remove Programs entry are gone.
- [ ] Confirm `%LOCALAPPDATA%\Island` and the Credential Manager entries remain, then remove them manually.
