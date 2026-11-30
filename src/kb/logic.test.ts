import { describe, expect, it } from "vitest";
import { anySourceEnabled } from "./logic";
import { configFixture } from "./testkit";
import type { KbConfig } from "./types";

describe("sources", () => {
  it("needs at least one source, and Antigravity alone counts", () => {
    const off = { enabled: false, root: null };
    const on = { enabled: true, root: null };
    expect(anySourceEnabled(configFixture())).toBe(true);
    expect(anySourceEnabled(configFixture({ sources: { claude: off, codex: off, antigravity: off } }))).toBe(false);
    expect(anySourceEnabled(configFixture({ sources: { claude: off, codex: off, antigravity: on } }))).toBe(true);
  });

  it("reads a config from before Antigravity without tripping", () => {
    const old = configFixture();
    const legacy = {
      ...old,
      sources: { claude: { enabled: false, root: null }, codex: { enabled: true, root: null } },
    } as unknown as KbConfig;
    expect(anySourceEnabled(legacy)).toBe(true);
    const none = {
      ...old,
      sources: { claude: { enabled: false, root: null }, codex: { enabled: false, root: null } },
    } as unknown as KbConfig;
    expect(anySourceEnabled(none)).toBe(false);
  });
});
