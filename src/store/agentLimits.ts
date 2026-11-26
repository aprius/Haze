import { create } from "zustand";
import { api, onAppActive, onPtyEvent, type AgentLimit, type CodexQuota, type LimitAgent, type LimitWindow } from "../lib/ipc";

const FOCUS_REFRESH_MS = 5 * 60_000;
const BACKGROUND_REFRESH_MS = 15 * 60_000;
const LOCAL_REFRESH_MS = 15_000;
type CodexRefresh = "active" | "poll" | "manual";

interface AgentLimitsStore {
  limits: Record<LimitAgent, AgentLimit | null>;
  refreshing: boolean;
  error: string | null;
  codexRefreshing: boolean;
  codexError: string | null;
  codexHistory: AgentLimit | null;
  refresh: () => Promise<void>;
  refreshCodex: (reason: CodexRefresh) => Promise<void>;
}

const EMPTY: Record<LimitAgent, AgentLimit | null> = {
  claude: null,
  codex: null,
  antigravity: null,
};

function toMap(list: AgentLimit[]): Record<LimitAgent, AgentLimit | null> {
  const next: Record<LimitAgent, AgentLimit | null> = {
    claude: null,
    codex: null,
    antigravity: null,
  };
  for (const item of list) {
    if (item.agent === "claude" || item.agent === "codex" || item.agent === "antigravity") {
      if (!next[item.agent] || item.updatedAt >= next[item.agent]!.updatedAt) {
        next[item.agent] = item;
      }
    }
  }
  return next;
}

function latestExpiredReset(limit: AgentLimit | null, now: number): number {
  const resets = [limit?.fiveHour?.resetsAt, limit?.sevenDay?.resetsAt];
  return Math.max(0, ...resets.filter((at): at is number => !!at && at <= now));
}

export const useAgentLimits = create<AgentLimitsStore>((set, get) => {
  let localCodex: AgentLimit[] = [];
  let codex: CodexQuota | null = null;
  let checkedAt = -Infinity;
  let resetRetryAt = 0;
  let resetRetryDelay = LOCAL_REFRESH_MS;

  const codexDisplay = () => {
    if (!codex) return { current: toMap(localCodex).codex, history: null };
    const { accountId } = codex;
    const current = localCodex.reduce((latest, report) => (
      accountId && report.accountId === accountId && (!latest || report.updatedAt > latest.updatedAt)
        ? report : latest
    ), codex.limit);
    const history = !current && codex.error
      ? toMap(localCodex.filter((report) => !report.accountId)).codex : null;
    return { current, history };
  };

  return {
    limits: EMPTY,
    refreshing: false,
    error: null,
    codexRefreshing: false,
    codexError: null,
    codexHistory: null,
    refresh: async () => {
      if (get().refreshing) return;
      set({ refreshing: true, error: null });
      try {
        const list = await api.agentLimits();
        localCodex = list.filter((item) => item.agent === "codex");
        const { current, history } = codexDisplay();
        set({ limits: { ...toMap(list), codex: current }, codexHistory: history });
      } catch {
        set({ error: "Could not read usage data. Showing the last observation." });
      } finally {
        set({ refreshing: false });
      }
    },
    refreshCodex: async (reason) => {
      if (get().codexRefreshing) return;
      const now = Date.now();
      const expiredAt = latestExpiredReset(get().limits.codex, now);
      const retryingReset = expiredAt > 0 || resetRetryAt > 0;
      const resetDue = (expiredAt > 0 && checkedAt < expiredAt) || (retryingReset && now >= resetRetryAt);
      const interval = reason === "active" ? FOCUS_REFRESH_MS : BACKGROUND_REFRESH_MS;
      if (reason !== "manual" && !resetDue && now >= checkedAt && now - checkedAt < interval) return;

      checkedAt = now;
      set({ codexRefreshing: true });
      let retryFailedReset = false;
      try {
        const reading = await api.refreshCodexQuota();
        if (!reading) return;
        const accountChanged = reading.accountId && codex?.accountId && reading.accountId !== codex.accountId;
        retryFailedReset = !!reading.error && !accountChanged;
        const previous = reading.accountId && codex?.accountId === reading.accountId ? codex.limit : null;
        codex = { ...reading, limit: reading.limit ?? (reading.error ? previous : null) };
        const { current, history } = codexDisplay();
        set((state) => ({
          codexError: reading.error,
          codexHistory: history,
          limits: { ...state.limits, codex: current },
        }));
      } catch (error) {
        retryFailedReset = true;
        set({ codexError: typeof error === "string" ? error : "Could not refresh Codex quota." });
      } finally {
        const finishedAt = Date.now();
        if (latestExpiredReset(get().limits.codex, finishedAt) || (retryingReset && retryFailedReset)) {
          resetRetryAt = finishedAt + resetRetryDelay;
          resetRetryDelay = Math.min(FOCUS_REFRESH_MS, resetRetryDelay * 2);
        } else {
          resetRetryAt = 0;
          resetRetryDelay = LOCAL_REFRESH_MS;
        }
        set({ codexRefreshing: false });
      }
    },
  };
});

export function limitTone(pct: number): "ok" | "warn" | "err" {
  if (pct >= 80) return "err";
  if (pct >= 50) return "warn";
  return "ok";
}

export function formatResetRemaining(resetsAt?: number | null, nowMs = Date.now()): string {
  if (!resetsAt || !Number.isFinite(resetsAt)) return "";
  const diffSec = Math.max(0, Math.floor((resetsAt - nowMs) / 1000));
  if (diffSec <= 0) return "";
  const days = Math.floor(diffSec / 86_400);
  const hours = Math.floor((diffSec % 86_400) / 3_600);
  const mins = Math.floor((diffSec % 3_600) / 60);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

export function usageStatus(limit: AgentLimit, nowMs = Date.now()): string {
  const age = Math.max(0, nowMs - limit.updatedAt);
  const ageText = age < 60_000 ? "just now" : age < 3_600_000
    ? `${Math.floor(age / 60_000)}m ago` : `${Math.floor(age / 3_600_000)}h ago`;
  const source = limit.source === "provider" ? "Codex account"
    : limit.source === "hook" ? "Agent hook" : limit.source === "session" ? "Agent session" : "Legacy cache";
  const staleAfter = limit.source === "provider" ? BACKGROUND_REFRESH_MS : FOCUS_REFRESH_MS;
  return `${source} · Updated ${ageText}${age >= staleAfter || !limit.source ? " · Stale" : ""}`;
}

export function observedWindow(win: LimitWindow | null | undefined, nowMs = Date.now()) {
  return win && Number.isFinite(win.usedPercent) && (!win.resetsAt || win.resetsAt > nowMs) ? win : null;
}

export function watchAgentLimits(): () => void {
  const { refresh, refreshCodex } = useAgentLimits.getState();
  void refresh();
  void refreshCodex("active");

  const pty = onPtyEvent((ev) => {
    if (ev.t === "agent") {
      void refresh();
      if (ev.status?.agent === "codex" && ev.status.state === "done" && document.hasFocus()) {
        void refreshCodex("active");
      }
    }
  });

  const focus = onAppActive((active) => {
    if (active) {
      void refresh();
      if (document.hasFocus()) void refreshCodex("active");
    }
  });

  const timer = window.setInterval(() => {
    if (!document.hidden) {
      void refresh();
      if (document.hasFocus()) void refreshCodex("poll");
    }
  }, LOCAL_REFRESH_MS);

  return () => {
    window.clearInterval(timer);
    void pty.then((unlisten) => unlisten());
    void focus.then((unlisten) => unlisten());
  };
}
