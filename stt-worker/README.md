# Speech recognition worker

The worker reads the existing local named-pipe protocol and sends completed
16 kHz mono WAV clips to Gnani. The API language is `en-IN`.

The app loads these variables from the repository `.env` file before starting
Tauri:

```powershell
$env:GNANI_API_KEY = 'your Gnani API key'
npm run tauri dev
```

Keep the API key out of source files, logs, screenshots, and commits. Do not
ship a shared provider key in a public desktop build; production use needs a
credential and billing approach approved for the app. Gnani receives the
recorded audio clip when the user stops recording. The REST service supports
clips up to 60 seconds; longer recordings are rejected locally before upload.

The app's Tauri bridge launches the worker automatically and forwards the
worker's partial, final, and failure messages as transcript events. The
worker's protocol is documented in `../stt-protocol/README.md`.
