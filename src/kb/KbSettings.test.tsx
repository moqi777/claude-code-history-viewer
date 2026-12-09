import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { overviewFixture } from "./fixtures";
import { KbSettings } from "./KbSettings";
import { configFixture, volumeFixture } from "./testkit";
import { useKbStore } from "./useKbStore";

const mocks = vi.hoisted(() => ({
  api: {} as ReturnType<typeof import("./testkit").apiMocks>,
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() },
}));

vi.mock("./api", async () => {
  const { apiMocks } = await import("./testkit");
  mocks.api = apiMocks();
  return { kbApi: mocks.api };
});
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("react-i18next", async (importOriginal) => {
  const { fakeT } = await import("./testkit");
  const value = { t: fakeT };
  return { ...(await importOriginal<typeof import("react-i18next")>()), useTranslation: () => value };
});

const probes = [
  { source: "claude", root: "/c", exists: true, sessions: 40, bytes: 1e6 },
  { source: "codex", root: "/x", exists: false, sessions: 0, bytes: 0 },
];

const openSettings = async (config = configFixture()) => {
  mocks.api.getConfig.mockResolvedValue(config);
  render(<KbSettings />);
  act(() => useKbStore.getState().openSettings());
  await screen.findByText("kb.settings.title");
  await screen.findByLabelText("kb.field.exclude");
};
const save = () => screen.getByRole("button", { name: "kb.settings.save" }) as HTMLButtonElement;

const shrinkStats = {
  files: 12,
  plain_bytes: 50_000_000,
  packed_bytes: 20_000_000,
  last_at: "2026-11-21T07:30:00Z",
  last_ms: 300,
  last_files: 2,
};

describe("KbSettings", () => {
  beforeEach(() => {
    useKbStore.setState({ ...useKbStore.getInitialState(), overview: overviewFixture() });
    for (const group of [mocks.api, mocks.toast]) {
      for (const fn of Object.values(group)) fn.mockReset();
    }
    mocks.api.probeSources.mockResolvedValue(probes);
    mocks.api.getConfigState.mockResolvedValue({ state: "valid", config: configFixture(), config_path: "/x" });
    mocks.api.getStatus.mockResolvedValue(overviewFixture());
    mocks.api.listSessions.mockResolvedValue([]);
    mocks.api.getBackupPresence.mockResolvedValue({ state: "disabled" });
    mocks.api.listExternalVolumes.mockResolvedValue([volumeFixture]);
    mocks.api.shrinkStats.mockResolvedValue(shrinkStats);
  });

  it("test buttons give a clear sentence for every setting", async () => {
    mocks.api.testScheduleEnv.mockResolvedValue({
      supported: true, launchctl_available: true, launch_agents_writable: true,
      exe: "/Applications/AgentKB.app/Contents/MacOS/AgentKB", stability: "stable", ok: true,
    });
    await openSettings();
    expect((await screen.findAllByText(/kb\.test\.sources\.found/))[0]?.textContent).toContain('"sessions":40');
    expect(screen.getByText(/kb\.test\.sources\.missing/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "kb.field.testSchedule" }));
    expect(await screen.findByText(/kb\.test\.schedule\.ok/)).toBeTruthy();

    fireEvent.change(screen.getByLabelText("kb.move.newDir"), { target: { value: "/Volumes/Big/KB" } });
    mocks.api.changeDataDirCheck.mockResolvedValue({
      target_state: "empty", needed_bytes: 3.1e9, free_bytes: 120e9, problem: null,
    });
    const testButtons = screen.getAllByRole("button", { name: "kb.field.test" });
    fireEvent.click(testButtons[testButtons.length - 1] as HTMLElement);
    expect(await screen.findByText(/kb\.move\.ready/)).toBeTruthy();
    expect(mocks.api.changeDataDirCheck).toHaveBeenCalledWith("/Volumes/Big/KB");
  });

  it("save is off until something changes, and saving reports the new interval", async () => {
    await openSettings();
    expect(save().disabled).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "kb.field.minutes {\"count\":5}" }));
    expect(save().disabled).toBe(false);
    mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: {}, schedule_error: null }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.toast.success).toHaveBeenCalledWith("kb.settings.saved"));
    expect(mocks.api.saveConfig.mock.calls[0]?.[0].interval_secs).toBe(300);
    await waitFor(() => expect(save().disabled).toBe(true));
  });

  it.each([5, 10, 15])("an interval of %i minutes selects its own preset button, not 'custom'", async (minutes) => {
    await openSettings({ ...configFixture(), interval_secs: minutes * 60 });
    const preset = screen.getByRole("button", { name: `kb.field.minutes {"count":${minutes}}` });
    expect(preset.getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "kb.field.custom" }).getAttribute("aria-pressed")).toBe("false");
  });

  it("an interval that is not a preset selects 'custom'", async () => {
    await openSettings({ ...configFixture(), interval_secs: 7 * 60 });
    expect(screen.getByRole("button", { name: "kb.field.custom" }).getAttribute("aria-pressed")).toBe("true");
  });

  it("a custom interval below one minute cannot be saved", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "kb.field.custom" }));
    fireEvent.change(screen.getByLabelText("kb.field.customMinutes"), { target: { value: "0" } });
    expect((await screen.findByRole("alert")).textContent).toBe("kb.field.intervalInvalid");
    expect(save().disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("kb.field.customMinutes"), { target: { value: "1" } });
    expect(save().disabled).toBe(false);
    mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: {}, schedule_error: null }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
    expect(mocks.api.saveConfig.mock.calls[0]?.[0].interval_secs).toBe(60);
  });

  it("excluded paths must be absolute", async () => {
    await openSettings();
    const box = screen.getByLabelText("kb.field.exclude");
    fireEvent.change(box, { target: { value: "relative/path" } });
    expect(screen.getByText("kb.field.excludeInvalid")).toBeTruthy();
    expect(save().disabled).toBe(true);
    fireEvent.change(box, { target: { value: "/tmp/a\n/tmp/b\n\n" } });
    expect(save().disabled).toBe(false);
    mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: null, schedule_error: null }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
    expect(mocks.api.saveConfig.mock.calls[0]?.[0].exclude_prefixes).toEqual(["/tmp/a", "/tmp/b"]);
  });

  it("excluded working directories are their own list, also absolute-only", async () => {
    await openSettings();
    const box = screen.getByLabelText("kb.field.excludeCwd");
    fireEvent.change(box, { target: { value: "scratch" } });
    expect(save().disabled).toBe(true);
    fireEvent.change(box, { target: { value: "/Users/me/scratch\n" } });
    expect(save().disabled).toBe(false);
    mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: null, schedule_error: null }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
    const sent = mocks.api.saveConfig.mock.calls[0]?.[0];
    expect(sent.exclude_cwd_prefixes).toEqual(["/Users/me/scratch"]);
    expect(sent.exclude_prefixes).toEqual([]);
  });

  it("a schedule failure after a save is reported, not hidden", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "kb.field.minutes {\"count\":15}" }));
    mocks.api.saveConfig.mockImplementation(async (config) => ({
      config, schedule: null, schedule_error: "launchctl failed",
    }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.toast.error).toHaveBeenCalled());
    expect(mocks.toast.error.mock.calls[0]?.[0]).toContain("launchctl failed");
  });

  it("a save the backend rejects is shown to the user", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "kb.field.minutes {\"count\":15}" }));
    mocks.api.saveConfig.mockRejectedValue(new Error("the backup disk test did not pass"));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.toast.error).toHaveBeenCalled());
    expect(mocks.toast.error.mock.calls[0]?.[0]).toContain("did not pass");
  });

  it("a new backup disk must pass its test before it can be saved", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("checkbox", { name: "kb.field.mirrorEnabled" }));
    fireEvent.click(await screen.findByRole("button", { name: /Backup1/ }));
    expect(save().disabled).toBe(true);
    mocks.api.testMirror.mockResolvedValue({
      state: "connected", volume: volumeFixture, free_bytes: 5e9, existing_bytes: 0,
    });
    const tests = screen.getAllByRole("button", { name: "kb.field.test" });
    fireEvent.click(tests[0] as HTMLElement);
    expect(await screen.findByText(/kb\.test\.mirror\.connected/)).toBeTruthy();
    await waitFor(() => expect(save().disabled).toBe(false));
  });

  it("moving the data folder: refuses bad targets, moves good ones, keeps the user informed", async () => {
    await openSettings();
    const input = screen.getByLabelText("kb.move.newDir");
    const testMove = () => {
      const tests = screen.getAllByRole("button", { name: "kb.field.test" });
      fireEvent.click(tests[tests.length - 1] as HTMLElement);
    };
    fireEvent.change(input, { target: { value: "/Users/me/AgentKB/sub" } });
    mocks.api.changeDataDirCheck.mockResolvedValue({
      target_state: "empty", needed_bytes: 1, free_bytes: 1, problem: "nested",
    });
    testMove();
    expect((await screen.findByRole("alert")).textContent).toBe("kb.move.problem.nested");
    expect(screen.queryByRole("button", { name: "kb.move.start" })).toBeNull();

    fireEvent.change(input, { target: { value: "/Volumes/Big/KB" } });
    mocks.api.changeDataDirCheck.mockResolvedValue({
      target_state: "empty", needed_bytes: 3e9, free_bytes: 100e9, problem: null,
    });
    testMove();
    mocks.api.changeDataDirRun.mockResolvedValue({
      report: { files: 10, bytes: 1, verified_files: 10, duration_ms: 5 }, schedule_error: null,
    });
    fireEvent.click(await screen.findByRole("button", { name: "kb.move.start" }));
    await waitFor(() => expect(mocks.toast.success).toHaveBeenCalled());
    expect(mocks.api.changeDataDirRun).toHaveBeenCalledWith("/Volumes/Big/KB", false);
    expect(mocks.toast.success.mock.calls[0]?.[0]).toContain("kb.move.done");
  });

  it("a failed move says nothing was switched", async () => {
    await openSettings();
    fireEvent.change(screen.getByLabelText("kb.move.newDir"), { target: { value: "/Volumes/Big/KB" } });
    mocks.api.changeDataDirCheck.mockResolvedValue({
      target_state: "empty", needed_bytes: 1, free_bytes: 10, problem: null,
    });
    const tests = screen.getAllByRole("button", { name: "kb.field.test" });
    fireEvent.click(tests[tests.length - 1] as HTMLElement);
    mocks.api.changeDataDirRun.mockRejectedValue(new Error("verification failed"));
    fireEvent.click(await screen.findByRole("button", { name: "kb.move.start" }));
    await waitFor(() => expect(mocks.toast.error).toHaveBeenCalled());
    expect(mocks.toast.error.mock.calls[0]?.[0]).toContain("kb.move.failed");
  });

  it("an existing AgentKB folder is offered as 'use this folder', not copied over", async () => {
    await openSettings();
    fireEvent.change(screen.getByLabelText("kb.move.newDir"), { target: { value: "/Volumes/Big/KB" } });
    mocks.api.changeDataDirCheck.mockResolvedValue({
      target_state: "existing_data", needed_bytes: 1, free_bytes: 10, problem: null,
    });
    const tests = screen.getAllByRole("button", { name: "kb.field.test" });
    fireEvent.click(tests[tests.length - 1] as HTMLElement);
    mocks.api.changeDataDirRun.mockResolvedValue({ report: null, schedule_error: null });
    fireEvent.click(await screen.findByRole("button", { name: "kb.move.useExisting" }));
    await waitFor(() => expect(mocks.api.changeDataDirRun).toHaveBeenCalledWith("/Volumes/Big/KB", true));
  });

  it("can start the wizard again", async () => {
    await openSettings();
    fireEvent.click(screen.getByRole("button", { name: "kb.settings.runWizard" }));
    expect(useKbStore.getState().wizard).toEqual({ open: true, mode: "rerun" });
    expect(useKbStore.getState().settingsOpen).toBe(false);
  });

  describe("daily digest", () => {
    const enable = () => screen.getByRole("checkbox", { name: "kb.digest.field.enable" }) as HTMLInputElement;

    it("shows the shared-quota sentence and the estimate from the last 7 days", async () => {
      mocks.api.digestDailyTokens.mockResolvedValue(420_000);
      await openSettings();
      expect(screen.getByText("kb.digest.sharedQuota")).toBeTruthy();
      expect((await screen.findByText(/kb\.digest\.field\.daily/)).textContent).toContain("kb.digest.tokens");
    });

    it("can only be turned on after a passing test, and saves the CLI path with it", async () => {
      mocks.api.digestDailyTokens.mockResolvedValue(null);
      mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: null, schedule_error: null }));
      await openSettings();
      expect(enable().disabled).toBe(true);
      mocks.api.digestTest.mockResolvedValue({
        ok: true, kind: null, message: null, cli: "/Users/me/.local/bin/claude",
        duration_ms: 12_000, input_tokens: 3200, output_tokens: 4, model: "claude-sonnet-5-5",
      });
      fireEvent.click(screen.getByRole("button", { name: "kb.digest.field.test" }));
      await waitFor(() => expect(enable().disabled).toBe(false));
      fireEvent.click(enable());
      fireEvent.change(screen.getByLabelText("kb.digest.field.model"), { target: { value: "claude-haiku-5-5" } });
      // Changing the model invalidated the test: it is on, but must be tested again to be turned on afresh.
      fireEvent.click(save());
      await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
      const sent = mocks.api.saveConfig.mock.calls[0]?.[0].digest;
      expect(sent).toMatchObject({
        enabled: true, model: "claude-haiku-5-5", cli_path: "/Users/me/.local/bin/claude",
      });
    });

    it("can pick Antigravity, pass its test, and save the agy CLI path", async () => {
      mocks.api.digestDailyTokens.mockResolvedValue(null);
      mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: null, schedule_error: null }));
      await openSettings();
      fireEvent.click(screen.getByRole("radio", { name: "kb.digest.engine.antigravity" }));
      expect(enable().disabled).toBe(true);
      mocks.api.digestTest.mockResolvedValue({
        ok: true, kind: null, message: null, cli: "/Users/me/.local/bin/agy",
        duration_ms: 8_000, input_tokens: 4166, output_tokens: 164, model: null,
      });
      fireEvent.click(screen.getByRole("button", { name: "kb.digest.field.test" }));
      await waitFor(() => expect(enable().disabled).toBe(false));
      fireEvent.click(enable());
      fireEvent.click(save());
      await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
      const sent = mocks.api.saveConfig.mock.calls[0]?.[0].digest;
      expect(sent).toMatchObject({
        enabled: true, engine: "antigravity", cli_path: "/Users/me/.local/bin/agy",
      });
      expect(mocks.api.digestTest.mock.calls[0]?.[0].engine).toBe("antigravity");
    });

    it("refuses a time or a session count the backend would reject", async () => {
      mocks.api.digestDailyTokens.mockResolvedValue(null);
      await openSettings();
      fireEvent.change(screen.getByLabelText("kb.digest.field.cap"), { target: { value: "0" } });
      expect(screen.getByText("kb.digest.field.invalid")).toBeTruthy();
      expect(save().disabled).toBe(true);
      fireEvent.change(screen.getByLabelText("kb.digest.field.cap"), { target: { value: "20" } });
      expect(save().disabled).toBe(false);
    });
  });
  it("old backup compression: shows what is compressed, saves the days, refuses bad ones", async () => {
    await openSettings();
    expect(
      await screen.findByText(/kb\.shrink\.stats/),
    ).toBeTruthy();
    expect(screen.getByText(/kb\.shrink\.stats/).textContent).toContain('"files":12');
    expect(screen.getByText(/kb\.shrink\.stats/).textContent).toContain('"saved":"30.0 MB"');

    const days = screen.getByLabelText("kb.shrink.afterDays") as HTMLInputElement;
    expect(days.value).toBe("30");
    fireEvent.change(days, { target: { value: "0" } });
    expect(screen.getByRole("alert").textContent).toContain("kb.shrink.daysInvalid");
    expect(save().disabled).toBe(true);

    fireEvent.change(days, { target: { value: "90" } });
    fireEvent.click(screen.getByLabelText("kb.shrink.enable"));
    expect(save().disabled).toBe(false);
    mocks.api.saveConfig.mockImplementation(async (config) => ({ config, schedule: {}, schedule_error: null }));
    fireEvent.click(save());
    await waitFor(() => expect(mocks.api.saveConfig).toHaveBeenCalled());
    expect(mocks.api.saveConfig.mock.calls[0]?.[0].pack).toEqual({ enabled: false, after_days: 90 });
  });

  it("compress now reports what it did, or that a collection is running", async () => {
    await openSettings();
    mocks.api.shrinkNow.mockResolvedValueOnce({
      status: "ok", packed_files: 3, plain_bytes: 9_000_000, packed_bytes: 4_000_000,
      failed_files: 0, left_behind: 0, remaining: 0, temp_files_removed: 0, duration_ms: 800,
      duplicates_removed: 0,
    });
    fireEvent.click(screen.getByRole("button", { name: "kb.shrink.now" }));
    await waitFor(() => expect(mocks.toast.success).toHaveBeenCalled());
    expect(String(mocks.toast.success.mock.calls[0]?.[0])).toContain("kb.shrink.nowDone");
    expect(mocks.api.shrinkStats).toHaveBeenCalledTimes(2);

    mocks.api.shrinkNow.mockResolvedValueOnce({ status: "skipped", packed_files: 0, plain_bytes: 0,
      packed_bytes: 0, failed_files: 0, left_behind: 0, remaining: 0, temp_files_removed: 0,
      duration_ms: 0, duplicates_removed: 0 });
    fireEvent.click(screen.getByRole("button", { name: "kb.shrink.now" }));
    await waitFor(() => expect(mocks.toast.info).toHaveBeenCalled());

    mocks.api.shrinkNow.mockRejectedValueOnce(new Error("disk full"));
    fireEvent.click(screen.getByRole("button", { name: "kb.shrink.now" }));
    await waitFor(() => expect(mocks.toast.error).toHaveBeenCalled());
    expect(String(mocks.toast.error.mock.calls.at(-1)?.[0])).toContain("disk full");
  });
});
