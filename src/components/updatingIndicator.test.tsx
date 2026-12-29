// @vitest-environment jsdom
// An update can run (or stay paused) for hours: what is on screen all that time must not animate
// endlessly, because every frame makes the web view redraw.
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { useStore } from "../lib/store";
import type { DataStatus } from "../lib/api";
import { Sidebar } from "./Sidebar";

const status = (updating: boolean, paused: boolean) => ({ updating, paused, components: [] }) as unknown as DataStatus;

describe("the update dot of the rail", () => {
  beforeEach(() => useStore.setState({ panel: "favorites", sidebarCollapsed: true }));
  afterEach(cleanup);

  it.each([
    ["running", false],
    ["paused", true],
  ])("is shown without an animation (%s)", (_name, paused) => {
    useStore.setState({ dataStatus: status(true, paused) });
    render(<Sidebar />);
    expect(screen.getByTestId("updating-dot").className).not.toMatch(/animate-/);
  });

  it("is gone when nothing is updating", () => {
    useStore.setState({ dataStatus: status(false, false) });
    render(<Sidebar />);
    expect(screen.queryByTestId("updating-dot")).toBeNull();
  });
});
