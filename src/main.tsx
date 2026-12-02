import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { SettingsApp } from "./features/settings/SettingsApp";
import { isSettingsWindow } from "./platform/windowRole";

const settingsWindow = isSettingsWindow();

createRoot(document.getElementById("root")!).render(
  <StrictMode>{settingsWindow ? <SettingsApp /> : <App />}</StrictMode>,
);
