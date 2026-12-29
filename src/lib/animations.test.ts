// No animation may run endlessly: the web view redraws the whole window for every frame, and a
// download, a check without an answer or a recording can stay on screen for hours.
import { describe, expect, it } from "vitest";
import styles from "../styles.css?raw";

const css = styles.replace(/\/\*[\s\S]*?\*\//g, "");
const components = import.meta.glob("../**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

describe("animations end", () => {
  it("the style sheet has no endless animation", () => {
    expect(css).toContain("@keyframes");
    expect(css).not.toMatch(/\binfinite\b/);
  });

  it("every animate-* class in use has a finite definition of our own", () => {
    const used = new Set<string>();
    for (const [file, text] of Object.entries(components)) {
      if (file.includes(".test.")) continue;
      expect(text, file).not.toMatch(/\binfinite\b|iterations:\s*Infinity/);
      for (const m of text.matchAll(/\banimate-(\[|[a-z]+)/g)) used.add(m[1]);
    }
    expect([...used].sort()).toEqual(["pulse", "spin"]);
    for (const name of used) {
      // Tailwind's own definition is endless; ours ends with the number of rounds
      expect(css).toMatch(new RegExp(`--animate-${name}:[^;]* \\d+;`));
    }
  });
});
