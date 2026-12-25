import { openUrl } from "@tauri-apps/plugin-opener";
import { toast } from "../components/Overlays";
import { errorMessage } from "./ipc";

/**
 * Whether a link goes to the system's browser or mail app. The webview itself
 * opens nothing: `window.open` is only for Haze's own windows (see
 * `create_main_window` in lib.rs), and following a link would replace the app.
 */
export const isExternalLink = (url: string): boolean => /^(https?:\/\/|mailto:)./i.test(url);

export function openExternal(url: string): void {
  openUrl(url).catch((e) => toast(`Could not open ${url}: ${errorMessage(e)}`, "error"));
}
