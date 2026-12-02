export interface PreviewEnvironment {
  DEV: boolean;
  VITE_ISLAND_PREVIEW?: string;
}

export function isPreviewEnabled(environment: PreviewEnvironment): boolean {
  return environment.DEV && environment.VITE_ISLAND_PREVIEW === "true";
}
