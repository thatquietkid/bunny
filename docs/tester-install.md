# Island tester install guide

Island is a per-user Windows app. The installer does not need administrator rights and installs under `%LOCALAPPDATA%\Island`.

## What you need

- Windows 10 or 11, 64-bit.
- A microphone.
- A Gnani API key: <https://app.gnani.ai/voice/api-keys>
- Optional: a Groq (or other OpenAI-compatible) key for questions and drafts: <https://console.groq.com/keys>

## Install

1. Run `Island_0.1.0_x64-setup.exe`.
2. Windows SmartScreen may show **“Windows protected your PC”** because the build is self-signed. Choose **More info**, then **Run anyway**.
3. Finish the installer. Island starts and opens **Island Settings** for first-run setup.

If your tester pack includes a certificate file (`.cer`), trust it first so Windows shows the publisher name:

1. Double-click the `.cer` file.
2. Choose **Install Certificate** → **Local Machine** (or **Current User**).
3. Place it in **Trusted Root Certification Authorities**.
4. Restart the installer.

You can verify a build's signature in PowerShell:

```powershell
Get-AuthenticodeSignature "Island_0.1.0_x64-setup.exe" | Format-List
```

`Status` should read `Valid`. With a self-signed certificate, the publisher is `Island Tester Build`, not a public certificate authority.

## First-run setup

1. **Welcome.** Island checks that Windows can see a microphone. If the check fails, open **Settings → Privacy & security → Microphone** and allow desktop apps to use the microphone.
2. **Your keys.** Paste the Gnani key. Cloud answers are on by default; add the LLM key now or later. Both keys are saved in **Windows Credential Manager**.
3. **Test.** Run **Test voice** and **Test cloud**. A failure is not a dead end; you can fix keys later from the tray menu.
4. **Try it.** The step shows the privacy disclosure and a **Run it now** button that runs “Open Notepad” without using the microphone. Choose **Finish setup**.

After that, hold **Ctrl+Space**, speak, and release. The pill at the top of the screen shows listening, transcription, thinking and the result.

## Where your data lives

| Data | Location |
| --- | --- |
| API keys | Windows Credential Manager, service `Island` |
| Endpoints, model, cloud toggle, onboarding flag | `%LOCALAPPDATA%\Island\settings.json` |
| Agent metrics | `%LOCALAPPDATA%\Island\logs\agent-utterances.jsonl` |

`settings.json` never contains a key. Island only tells its window whether a key is saved, never the key itself.

Audio recordings are sent to Gnani for transcription. Screen pixels are read with on-device Windows OCR; only masked text is sent to the LLM. Emails, phone numbers and card-like numbers become placeholders first.

## Change or remove keys

Open **Island Settings** from the tray menu, edit the endpoint, model or key, then choose **Save changes**. Choose **Remove saved key** to delete a key from Credential Manager. Changes apply to the next request without restarting the app.

Cloud can be turned off entirely. Local actions keep working; questions and drafts wait until cloud is back on.

## Uninstall

1. Open **Settings → Apps → Installed apps**.
2. Find **Island** and choose **Uninstall**.
3. The uninstaller removes the program files.

The uninstaller leaves your settings file and Credential Manager entries in place so a reinstall keeps your keys. To remove them completely:

1. Delete `%LOCALAPPDATA%\Island`.
2. Open **Control Panel → Credential Manager → Windows Credentials** and remove the entries named `Island`.

## Known limitations

- The build is self-signed. SmartScreen warnings are expected until the certificate is trusted.
- Use the default install location. A custom folder whose path contains spaces can leave shortcuts behind after a silent uninstall.
- If the setup window does not appear, look for the Island icon in the notification area and choose **Settings**.
- Push-to-talk needs the app running. Quit it from the tray menu.
- Gnani is the only speech-to-text provider in this build.
