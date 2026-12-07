/** macOS (the page only: Node, which runs the unit tests, reports "MacIntel" on a Mac developer
 * machine, so it never counts as one). */
export const IS_MAC = typeof window !== "undefined" && typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent || "");
