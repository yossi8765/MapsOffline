// One table drives both the keyboard handler (App.tsx) and the shortcuts dialog, so the two can
// never drift apart again. Keys are physical (KeyboardEvent.code) so they work in the Hebrew
// layout too (D = ג, L = ך, N = מ, T = א, / = .).
import type { I18nKey } from "./i18n";
import type { Store } from "./store";
import { toggleFullscreen } from "./fullscreen";

/** macOS: the Command key (⌘) plays the part of Ctrl, and keys are shown the Mac way (⌘K). */
// (the page only: Node, which runs the unit tests, reports "MacIntel" on a Mac developer machine)
export const IS_MAC = typeof window !== "undefined" && typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent || "");

export interface Shortcut {
  id: string;
  /** KeyboardEvent.code values that trigger it (any of them). */
  codes: string[];
  /** Ctrl on Windows / Linux, ⌘ on macOS. */
  ctrl?: boolean;
  shift?: boolean;
  /** Also while a text field has the focus (Ctrl shortcuts). Plain keys never fire while typing. */
  whileTyping?: boolean;
  /** What the dialog shows, e.g. "Ctrl+F", "/". */
  keys: string[];
  label: I18nKey;
  /** Shown in the dialog only (MapLibre or the browser handles it). */
  displayOnly?: boolean;
  /** Only on macOS / everywhere but macOS. */
  macOnly?: boolean;
  notMac?: boolean;
  /** macOS: needs the Control key too (⌃⌘F). */
  macCtrl?: boolean;
  run?: (s: Store) => void;
}

export const SHORTCUTS: Shortcut[] = [
  { id: "search", codes: ["KeyF"], ctrl: true, whileTyping: true, keys: ["Ctrl+F", "/"], label: "shortcutSearch", run: (s) => s.focusSearch() },
  { id: "searchSlash", codes: ["Slash"], keys: [], label: "shortcutSearch", run: (s) => s.focusSearch() },
  { id: "palette", codes: ["KeyK"], ctrl: true, whileTyping: true, keys: ["Ctrl+K"], label: "shortcutPalette", run: (s) => s.setPaletteOpen(!s.paletteOpen) },
  {
    id: "newRoute",
    codes: ["KeyR"],
    ctrl: true,
    whileTyping: true,
    keys: ["Ctrl+R"],
    label: "shortcutRoute",
    run: (s) => {
      s.clearRoute();
      s.setPanel("route");
    },
  },
  { id: "routePanel", codes: ["KeyD"], keys: ["D"], label: "shortcutRoutePanel", run: (s) => s.setPanel("route") },
  // ⌘H hides the app on a Mac (system menu): history is ⌘Y there, as in Safari
  { id: "history", codes: ["KeyH"], ctrl: true, whileTyping: true, keys: ["Ctrl+H"], label: "shortcutHistory", notMac: true, run: (s) => s.setPanel("history") },
  { id: "historyMac", codes: ["KeyY"], ctrl: true, whileTyping: true, keys: ["Ctrl+Y"], label: "shortcutHistory", macOnly: true, run: (s) => s.setPanel("history") },
  { id: "favorites", codes: ["KeyB"], ctrl: true, whileTyping: true, keys: ["Ctrl+B"], label: "shortcutFavorites", run: (s) => s.setPanel("favorites") },
  { id: "settings", codes: ["Comma"], ctrl: true, whileTyping: true, keys: ["Ctrl+,"], label: "shortcutSettings", run: (s) => s.setPanel("settings") },
  { id: "data", codes: ["KeyD"], ctrl: true, shift: true, whileTyping: true, keys: ["Ctrl+Shift+D"], label: "shortcutData", run: (s) => s.setPanel("data") },
  { id: "print", codes: ["KeyP"], ctrl: true, whileTyping: true, keys: ["Ctrl+P"], label: "shortcutPrint", run: (s) => s.requestPrint() },
  { id: "locate", codes: ["KeyL"], keys: ["L"], label: "shortcutLocate", run: (s) => void s.locate(true) },
  { id: "layers", codes: ["KeyM"], keys: ["M"], label: "shortcutLayers", run: (s) => s.toggleLayers() },
  { id: "categories", codes: ["KeyC"], keys: ["C"], label: "shortcutCategories", run: (s) => s.setMapPopover("categories") },
  { id: "nearby", codes: ["KeyB"], keys: ["B"], label: "shortcutNearby", run: (s) => void s.showNearby(s.mapCenter[0], s.mapCenter[1]) },
  { id: "measure", codes: ["KeyR"], keys: ["R"], label: "shortcutMeasure", run: (s) => s.startMeasure() },
  { id: "north", codes: ["KeyN"], keys: ["N"], label: "shortcutNorth", run: (s) => s.bumpNorthUp() },
  { id: "3d", codes: ["KeyT"], keys: ["T"], label: "shortcut3d", run: (s) => s.setLayers({ buildings3d: !s.layers.buildings3d }) },
  { id: "fullscreen", codes: ["F11"], keys: ["F11"], label: "shortcutFullscreen", notMac: true, run: () => void toggleFullscreen() },
  // macOS: Control-Command-F (the system's full-screen key; the app menu's View item uses it too)
  { id: "fullscreenMac", codes: ["KeyF"], ctrl: true, macCtrl: true, keys: ["⌃⌘F"], label: "shortcutFullscreen", macOnly: true, run: () => void toggleFullscreen() },
  { id: "help", codes: ["Slash"], shift: true, keys: ["?"], label: "shortcutHelp", run: (s) => s.setShortcutsOpen(!s.shortcutsOpen) },
  { id: "zoom", codes: [], keys: ["+", "−"], label: "shortcutZoom", displayOnly: true },
  { id: "esc", codes: [], keys: ["Esc"], label: "shortcutEsc", displayOnly: true },
];

/** Keys the WebView would use for itself (reload, history navigation): always swallowed. */
const BROWSER_KEYS = new Set(["F5", "BrowserBack", "BrowserForward", "BrowserRefresh"]);

export function isBrowserKey(e: Pick<KeyboardEvent, "code" | "key" | "ctrlKey" | "shiftKey" | "altKey"> & Partial<Pick<KeyboardEvent, "metaKey">>, mac = IS_MAC): boolean {
  if (BROWSER_KEYS.has(e.code) || BROWSER_KEYS.has(e.key)) return true;
  const mod = mac ? !!e.metaKey : e.ctrlKey;
  if (mod && e.shiftKey && e.code === "KeyR") return true; // hard reload
  if (e.altKey && (e.code === "ArrowLeft" || e.code === "ArrowRight")) return true; // back / forward
  // WebKit on the Mac: ⌘[ / ⌘] are back / forward
  if (mac && e.metaKey && (e.code === "BracketLeft" || e.code === "BracketRight")) return true;
  return false;
}

const onThis = (s: Shortcut, mac: boolean) => !(mac ? s.notMac : s.macOnly);

/** The shortcut this key press means, if any. `typing`: a text field has the focus. */
export function matchShortcut(e: Pick<KeyboardEvent, "code" | "ctrlKey" | "shiftKey" | "altKey" | "metaKey">, typing: boolean, mac = IS_MAC): Shortcut | undefined {
  if (e.altKey) return undefined;
  // the platform's command key: Ctrl, or ⌘ on a Mac (where a bare Ctrl is only part of ⌃⌘F)
  const cmd = mac ? e.metaKey : e.ctrlKey;
  if (!mac && e.metaKey) return undefined;
  return SHORTCUTS.find(
    (s) =>
      !s.displayOnly &&
      onThis(s, mac) &&
      s.codes.includes(e.code) &&
      !!s.ctrl === cmd &&
      (!mac || !!s.macCtrl === e.ctrlKey) &&
      !!s.shift === e.shiftKey &&
      (!typing || (s.whileTyping && s.ctrl)),
  );
}

/** "Ctrl+Shift+D" as this system writes it: unchanged, or "⇧⌘D" on a Mac. */
export function keyLabel(k: string, mac = IS_MAC): string {
  if (!mac || !k.startsWith("Ctrl+")) return k;
  const rest = k.slice(5);
  return rest.startsWith("Shift+") ? `⇧⌘${rest.slice(6)}` : `⌘${rest}`;
}

/** Rows for the dialog: one per label, keys merged (Ctrl+F and / both search). */
export function shortcutRows(mac = IS_MAC): { label: I18nKey; keys: string[] }[] {
  const rows: { label: I18nKey; keys: string[] }[] = [];
  for (const s of SHORTCUTS) {
    if (!s.keys.length || !onThis(s, mac)) continue;
    const keys = s.keys.map((k) => keyLabel(k, mac));
    const row = rows.find((r) => r.label === s.label);
    if (row) row.keys.push(...keys.filter((k) => !row.keys.includes(k)));
    else rows.push({ label: s.label, keys });
  }
  return rows;
}

/** "Ctrl+K" (or "⌘K" on a Mac) style hint for a shortcut id (tooltips). */
export function shortcutHint(id: string, mac = IS_MAC): string | undefined {
  const s = SHORTCUTS.find((s) => s.id === id && onThis(s, mac)) ?? (id === "history" && mac ? SHORTCUTS.find((s) => s.id === "historyMac") : undefined);
  const k = s?.keys[0];
  return k === undefined ? undefined : keyLabel(k, mac);
}

/** Every "Ctrl+…" inside a sentence written the way this system writes it (teaching tips). */
export function keyLabelsIn(text: string, mac = IS_MAC): string {
  return mac ? text.replace(/Ctrl\+(Shift\+)?(\S)/g, (_, sh: string | undefined, k: string) => keyLabel(`Ctrl+${sh ?? ""}${k}`, mac)) : text;
}
