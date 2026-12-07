// macOS menu bar (src-tauri/src/mac_menu.rs): the labels in the app's language, and the menu's
// items run through the same shortcuts table as the keyboard (their ⌘ keys belong to the menu).
import { invoke } from "@tauri-apps/api/core";
import { translate, type I18nKey } from "./i18n";
import { SHORTCUTS } from "./shortcuts";
import type { Store } from "./store";

/** Menu label key of each shortcut the menu offers (ids as in shortcuts.ts). */
const ACTION_LABELS: Record<string, I18nKey> = {
  search: "shortcutSearch",
  palette: "shortcutPalette",
  newRoute: "shortcutRoute",
  locate: "shortcutLocate",
  nearby: "shortcutNearby",
  categories: "shortcutCategories",
  measure: "shortcutMeasure",
  historyMac: "shortcutHistory",
  favorites: "shortcutFavorites",
  data: "shortcutData",
  print: "shortcutPrint",
  layers: "shortcutLayers",
  "3d": "shortcut3d",
  north: "shortcutNorth",
  help: "shortcutHelp",
  settings: "shortcutSettings",
};

const MENU_LABELS: Record<string, I18nKey> = {
  appName: "appName",
  about: "menuAbout",
  services: "menuServices",
  hide: "menuHide",
  hideOthers: "menuHideOthers",
  showAll: "menuShowAll",
  quit: "menuQuit",
  edit: "menuEdit",
  undo: "menuUndo",
  redo: "menuRedo",
  cut: "menuCut",
  copy: "menuCopy",
  paste: "menuPaste",
  selectAll: "menuSelectAll",
  map: "menuMap",
  view: "menuView",
  window: "menuWindow",
  minimize: "menuMinimize",
  zoom: "menuZoom",
  fullscreen: "shortcutFullscreen",
  closeWindow: "menuCloseWindow",
  helpMenu: "menuHelp",
};

/** Every label the menu needs. Menu items that open a window end in "…" (the Mac convention). */
export function menuLabels(lang: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, key] of Object.entries(MENU_LABELS)) out[k] = translate(lang, key, true);
  for (const [id, key] of Object.entries(ACTION_LABELS)) out[id] = translate(lang, key, true) + (id === "settings" || id === "print" ? "…" : "");
  return out;
}

export function setAppMenu(lang: string): Promise<void> {
  return invoke("set_app_menu", { labels: menuLabels(lang) });
}

/** Run the shortcut a menu item stands for. */
export function runMenuAction(id: string, s: Store): void {
  SHORTCUTS.find((sc) => sc.id === id)?.run?.(s);
}

export const MENU_ACTION_IDS = Object.keys(ACTION_LABELS);
