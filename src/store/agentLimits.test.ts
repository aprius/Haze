import * as ipc from "../lib/ipc";
import { describe, expect, it, vi } from "vitest";
import { observedWindow, usageStatus, formatResetRemaining, limitTone, useAgentLimits, watchAgentLimits } from "./agentLimits";

const { api } = ipc;

describe("agentLimits", () => {
  it("preserves zero usage but hides an expired or invalid observation", () => {
    const now = 1_776_000_000_000;
    expect(observedWindow({ usedPercent: 0, resetsAt: now + 1 }, now)?.usedPercent).toBe(0);
    expect(observedWindow({ usedPercent: 95, resetsAt: now }, now)).toBeNull();
    expect(observedWindow({ usedPercent: NaN }, now)).toBeNull();
    expect(observedWindow(null, now)).toBeNull();
  });

  it("labels old and legacy observations without pretending refresh made them fresh", () => {
    const now = 1_776_000_000_000;
    const data = { agent: "claude" as const, updatedAt: now - 600_000, source: "hook" as const };
    expect(usageStatus(data, now)).toBe("Agent hook · Updated 10m ago · Stale");
    expect(usageStatus({ ...data, updatedAt: now, source: null }, now)).toContain("Legacy cache");
    expect(usageStatus({ ...data, updatedAt: now }, now)).not.toContain("Stale");
  });

  it("selects the newest account snapshot regardless of input order and retains it on read failure", async () => {
    const latest = { agent: "claude" as const, accountId: "b", updatedAt: 200, source: "hook" as const };
    const request = vi.spyOn(api, "agentLimits").mockResolvedValue([
      latest, { ...latest, accountId: "a", updatedAt: 100 },
    ]);
    await useAgentLimits.getState().refresh();
    expect(useAgentLimits.getState().limits.claude).toEqual(latest);
    request.mockRejectedValueOnce(new Error("unavailable"));
    await useAgentLimits.getState().refresh();
    expect(useAgentLimits.getState().limits.claude).toEqual(latest);
    expect(useAgentLimits.getState().error).toContain("Could not read");
    expect(useAgentLimits.getState().refreshing).toBe(false);
    request.mockRestore();
  });

  it("formats reset remaining time and color tones", () => {
    const now = 1_776_000_000_000;
    expect(formatResetRemaining(now + (2 * 86400 + 5 * 3600) * 1000, now)).toBe("2d 5h");
    expect(formatResetRemaining(now + (3 * 3600 + 45 * 60) * 1000, now)).toBe("3h 45m");
    expect(formatResetRemaining(now + 18 * 60 * 1000, now)).toBe("18m");
    expect(formatResetRemaining(now - 1000, now)).toBe("");

    expect(limitTone(30)).toBe("ok");
    expect(limitTone(50)).toBe("warn");
    expect(limitTone(80)).toBe("err");
  });

  it("keeps unverified history during an outage and retries at reset with backoff", async () => {
    vi.useFakeTimers();
    const now = Date.now();
    vi.stubGlobal("window", { setInterval, clearInterval });
    vi.stubGlobal("document", { hidden: false, hasFocus: () => true });
    const account = { agent: "codex", accountId: "active", updatedAt: now, source: "provider" } as const;
    const resetsAt = now + 5 * 60_000 + 30_000;
    const beforeReset = { accountId: "active", error: null,
      limit: { ...account, fiveHour: { usedPercent: 95, resetsAt } } };
    const unavailable = { accountId: "active", limit: null, error: "Could not refresh Codex quota." };
    const anonymous = { ...account, source: "session", accountId: null } as const;
    const request = vi.spyOn(api, "refreshCodexQuota")
      .mockResolvedValueOnce(unavailable)
      .mockResolvedValueOnce(beforeReset)
      .mockRejectedValueOnce("Codex quota check timed out.")
      .mockResolvedValueOnce(beforeReset)
      .mockResolvedValueOnce({
        accountId: "active", error: null,
        limit: { ...account, updatedAt: resetsAt + 45_000, fiveHour: { usedPercent: 0, resetsAt: now + 18_000_000 } },
      })
      .mockResolvedValue({ accountId: "changed", limit: null, error: "Could not refresh Codex quota." });
    vi.spyOn(api, "agentLimits").mockResolvedValue([
      anonymous, { ...anonymous, accountId: "other", updatedAt: now + 1 },
    ]);
    let onFocus: ((active: boolean) => void) | undefined;
    vi.spyOn(ipc, "onAppActive").mockImplementation(async (callback) => {
      onFocus = callback;
      return () => {};
    });
    vi.spyOn(ipc, "onPtyEvent").mockResolvedValue(() => {});
    const stop = watchAgentLimits();
    try {
      await vi.advanceTimersByTimeAsync(15_000);
      expect(request).toHaveBeenCalledTimes(1);
      expect(useAgentLimits.getState().limits.codex).toBeNull();
      expect(useAgentLimits.getState().codexHistory).toEqual(anonymous);

      await vi.advanceTimersByTimeAsync(5 * 60_000 - 15_000);
      onFocus?.(true);
      await vi.advanceTimersByTimeAsync(0);
      expect(request).toHaveBeenCalledTimes(2);
      expect(useAgentLimits.getState().limits.codex?.accountId).toBe("active");
      expect(useAgentLimits.getState().limits.codex?.fiveHour?.usedPercent).toBe(95);
      expect(useAgentLimits.getState().codexHistory).toBeNull();

      await vi.advanceTimersByTimeAsync(30_000);
      expect(request).toHaveBeenCalledTimes(3);
      await vi.advanceTimersByTimeAsync(30_000);
      expect(request).toHaveBeenCalledTimes(4);
      await vi.advanceTimersByTimeAsync(15_000);
      expect(request).toHaveBeenCalledTimes(5);
      expect(useAgentLimits.getState().limits.codex?.fiveHour?.usedPercent).toBe(0);

      await vi.advanceTimersByTimeAsync(5 * 60_000);
      onFocus?.(true);
      await vi.advanceTimersByTimeAsync(0);
      expect(request).toHaveBeenCalledTimes(6);
      expect(useAgentLimits.getState().limits.codex).toBeNull();
      expect(useAgentLimits.getState().codexHistory).toEqual(anonymous);

      const privateLimit = { ...account, accountId: null, updatedAt: Date.now(),
        fiveHour: { usedPercent: 95, resetsAt: Date.now() + 15_000 } };
      request
        .mockResolvedValueOnce({ accountId: null, error: null, limit: privateLimit })
        .mockResolvedValueOnce({ ...unavailable, accountId: null })
        .mockResolvedValueOnce({
          accountId: null, error: null,
          limit: { ...privateLimit, fiveHour: { usedPercent: 0, resetsAt: Date.now() + 18_000_000 } },
        });
      await useAgentLimits.getState().refreshCodex("manual");
      await vi.advanceTimersByTimeAsync(15_000);
      expect(request).toHaveBeenCalledTimes(8);
      expect(useAgentLimits.getState().limits.codex).toBeNull();
      await vi.advanceTimersByTimeAsync(15_000);
      expect(request).toHaveBeenCalledTimes(9);
      expect(useAgentLimits.getState().limits.codex?.fiveHour?.usedPercent).toBe(0);
    } finally {
      stop();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });
});
