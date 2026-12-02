/**
 * Mirrors `normalize_endpoint` in src-tauri/src/settings.rs: an empty value
 * falls back to the default, anything else must be an HTTPS URL with a host.
 */
export function endpointError(value: string, label: string): string | null {
  const candidate = value.trim();
  if (!candidate) {
    return null;
  }

  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return `${label} must be a valid HTTPS URL.`;
  }

  if (parsed.protocol !== "https:") {
    return `${label} must start with https://.`;
  }
  if (!parsed.hostname) {
    return `${label} needs a host name.`;
  }

  return null;
}
