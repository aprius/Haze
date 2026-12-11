// Terminal sessions live in the PTY host; this mirrors their list and routes
// host events to the xterm views.
import { create } from "zustand";
import { api, errorMessage, onPtyEvent, type AgentSessionSummary, type AgentStatus, type PtyEvent, type SessionInfo } from "../lib/ipc";
import { useTheme } from "../lib/theme";
import { projectForPath, useWorkspace, type AgentSessionRef } from "./workspace";

interface TerminalsState {
  sessions: Record<string, SessionInfo>;
  /** Terminals whose agent needs a look (waiting, finished, failed) and that you have not opened since. */
  attention: Record<string, boolean>;
  connected: boolean;
  error: string | null;
}

export const useTerminals = create<TerminalsState>(() => ({ sessions: {}, attention: {}, connected: false, error: null }));

const AGENT_NAMES: Record<string, string> = { claude: "Claude Code", codex: "Codex", gemini: "Gemini CLI", antigravity: "Antigravity", opencode: "OpenCode", deepcode: "Deep Code", commandcode: "Command Code", agent: "Agent" };
export const agentName = (agent: string) => AGENT_NAMES[agent] ?? agent;

const AGENT_BADGES: Record<string, string> = { claude: "CC", codex: "CX", gemini: "GM", antigravity: "AG", opencode: "OC", deepcode: "DC", commandcode: "CM" };
/** Two letters for a terminal tab's agent badge. */
export const agentBadge = (agent: string) => AGENT_BADGES[agent] ?? (agent === "agent" ? "AI" : agent.slice(0, 2).toUpperCase());

/** The turn ended but a check its hooks run (`haze report`) is not finished: the agent may go on to fix what it finds. */
export const isChecking = (a: AgentStatus | null | undefined): boolean =>
  a?.state === "done" && !!a.checks?.some((c) => c.state === "running");

/** The state a badge shows: "done" stays "working" while the turn's checks run. */
export const shownState = (a: AgentStatus): AgentStatus["state"] => (isChecking(a) ? "working" : a.state);

export type ProjectAgentState = "error" | "waiting" | "done" | "working";

/**
 * The one state that sums up a project's agents, most urgent first: an unseen
 * error, a question waiting for you, an unseen finished turn, then work going on.
 * A mark for a look counts only while the agent still is in the state it marked.
 */
export function projectAgentState(
  sessions: Record<string, { projectId: string | null; agent: AgentStatus | null }>,
  attention: Record<string, boolean>,
  projectId: string | null,
): ProjectAgentState | null {
  const agents = Object.entries(sessions)
    .filter(([, x]) => x.projectId === projectId && x.agent)
    .map(([id, x]) => ({ a: x.agent!, seen: !attention[id] }));
  if (agents.some(({ a, seen }) => a.state === "error" && !seen)) return "error";
  if (agents.some(({ a }) => a.state === "waiting")) return "waiting";
  if (agents.some(({ a, seen }) => !seen && needsLook(a))) return "done";
  return agents.some(({ a }) => shownState(a) === "working") ? "working" : null;
}

export const failedChecks = (a: AgentStatus | null | undefined) => a?.checks?.filter((c) => c.state === "fail") ?? [];

/** One line per check, for tooltips. */
export const checkLines = (a: AgentStatus): string[] =>
  (a.checks ?? []).map((c) => `${c.state === "ok" ? "✓" : c.state === "fail" ? "✗" : "…"} ${c.name}${c.summary ? ` — ${c.summary}` : ""}`);

/** Worth a look: waiting for you, failed, or done with its checks finished. */
export const needsLook = (a: AgentStatus | null | undefined): boolean =>
  !!a && (a.state === "waiting" || a.state === "error" || (a.state === "done" && !isChecking(a)));

/** True when the user is looking at this terminal right now. */
function isWatching(id: string): boolean {
  if (!document.hasFocus()) return false;
  const ws = useWorkspace.getState();
  const project = ws.projects.find((p) => p.id === ws.activeProjectId);
  const ui = project ? ws.ui[project.id] : undefined;
  return !!ui && ui.terminalVisible && ui.activeTerminal === id;
}

export function acknowledge(id: string): void {
  if (useTerminals.getState().attention[id]) {
    useTerminals.setState((s) => {
      const attention = { ...s.attention };
      delete attention[id];
      return { attention };
    });
  }
}

async function notify(title: string, body: string) {
  if (!useWorkspace.getState().notifyAgents) return;
  try {
    const n = await import("@tauri-apps/plugin-notification");
    let granted = await n.isPermissionGranted();
    if (!granted) granted = (await n.requestPermission()) === "granted";
    if (granted) n.sendNotification({ title, body });
  } catch (e) {
    console.warn("notification failed", e);
  }
}

/**
 * How long "done" waits before it is announced: a hook that checks the turn
 * (compile, lint) starts beside Haze's own and reports a moment later.
 */
const DONE_GRACE_MS = 2000;
const pendingDone = new Map<string, ReturnType<typeof setTimeout>>();

function cancelDone(id: string) {
  clearTimeout(pendingDone.get(id));
  pendingDone.delete(id);
}

/** The command that resumes an agent's conversation, or null for agents that cannot. */
export function resumeCommand(agent: string, sessionId: string): string | null {
  if (!/^[\w-]+$/.test(sessionId)) return null;
  if (agent === "claude") return `claude --resume ${sessionId}`;
  if (agent === "codex") return `codex resume ${sessionId}`;
  if (agent === "commandcode") return `commandcode --resume ${sessionId}`;
  return null;
}

/**
 * Keeps what it takes to resume a terminal's agent once the terminal is gone
 * (the PTY host dies with a reboot): set while the agent reports its
 * conversation, dropped when the agent ends or the tab is closed.
 */
function trackAgentSession(projectId: string | null, id: string, title: string, cwd: string, status: AgentStatus | null) {
  if (!projectId) return;
  const ui = useWorkspace.getState().ui[projectId];
  if (!ui) return;
  const cur = ui.agentSessions[id];
  const next: AgentSessionRef | undefined =
    status?.sessionId && resumeCommand(status.agent, status.sessionId)
      ? { agent: status.agent, sessionId: status.sessionId, cwd, title, state: status.state, at: status.at }
      : status && cur && status.agent === cur.agent
        ? { ...cur, state: status.state, at: status.at } // a status without the id (a notification): same conversation
        : status
          ? cur
          : undefined;
  const same = (a: AgentSessionRef, b: AgentSessionRef) =>
    a.agent === b.agent && a.sessionId === b.sessionId && a.title === b.title && a.cwd === b.cwd && a.state === b.state && a.at === b.at;
  if (next === cur || (next && cur && same(next, cur))) return;
  useWorkspace.getState().updateUi(projectId, (u) => {
    const agentSessions = { ...u.agentSessions };
    if (next) agentSessions[id] = next;
    else delete agentSessions[id];
    return { agentSessions };
  });
}

/** Summaries of conversations offered for resuming, by session id: read once from the agent's transcript. */
const summaries = new Map<string, Promise<AgentSessionSummary | null>>();

/** What the conversation was about (title, last prompt), or null when its transcript is not found. */
export function agentSessionSummary(agent: string, sessionId: string): Promise<AgentSessionSummary | null> {
  const key = `${agent}:${sessionId}`;
  let p = summaries.get(key);
  if (!p) {
    p = api.agentSessionSummary(agent, sessionId).catch(() => null);
    summaries.set(key, p);
  }
  return p;
}

/** "working" → what the agent was doing when its terminal went, for the resume banner. */
export function interruptedWhat(state: AgentSessionRef["state"]): string | null {
  switch (state) {
    case "working":
      return "cut off mid-turn";
    case "waiting":
      return "was waiting for you";
    case "error":
      return "had stopped with an error";
    case "done":
    case "idle":
      return "had finished its turn";
    default:
      return null;
  }
}

/** "5m ago", "3h ago", "2d ago". */
export function ago(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

const resuming = new Set<string>();

/** Starts a new terminal in the saved folder and resumes the agent's conversation in it. */
export async function resumeAgent(projectId: string, terminalId: string): Promise<void> {
  const ref = useWorkspace.getState().ui[projectId]?.agentSessions[terminalId];
  const command = ref && resumeCommand(ref.agent, ref.sessionId);
  if (!ref || !command || resuming.has(terminalId)) return;
  resuming.add(terminalId);
  try {
    const id = await newTerminal(projectId, ref.cwd, { title: ref.title });
    if (!id) return;
    // Typed ahead of the shell's prompt: the terminal holds it until the shell reads.
    await api.ptyWrite(id, command + "\r");
    dismissAgentSession(projectId, terminalId);
  } finally {
    resuming.delete(terminalId);
  }
}

export function dismissAgentSession(projectId: string, terminalId: string): void {
  if (!useWorkspace.getState().ui[projectId]?.agentSessions[terminalId]) return;
  useWorkspace.getState().updateUi(projectId, (u) => {
    const agentSessions = { ...u.agentSessions };
    delete agentSessions[terminalId];
    return { agentSessions };
  });
}

function onAgent(id: string, status: AgentStatus | null) {
  const prev = useTerminals.getState().sessions[id];
  if (!prev) return;
  useTerminals.setState((s) => ({ sessions: { ...s.sessions, [id]: { ...prev, agent: status } } }));
  trackAgentSession(prev.projectId, id, prev.title, prev.cwd, status);
  if (!status || !needsLook(status)) {
    // Back at work (or gone): a mark from its last turn no longer says anything true.
    cancelDone(id);
    return acknowledge(id);
  }
  // A check finishing on a turn already announced (or about to be) is not news.
  if (needsLook(prev.agent) && prev.agent?.state === status.state) return;
  if (status.state !== "done") return announce(id);
  cancelDone(id);
  pendingDone.set(
    id,
    setTimeout(() => {
      pendingDone.delete(id);
      if (useTerminals.getState().sessions[id]?.agent?.state === "done") announce(id);
    }, DONE_GRACE_MS),
  );
}

/** Marks a terminal for a look and notifies, unless the user is looking at it. */
function announce(id: string) {
  const session = useTerminals.getState().sessions[id];
  const status = session?.agent;
  if (!status || !needsLook(status) || isWatching(id)) return;
  useTerminals.setState((s) => ({ attention: { ...s.attention, [id]: true } }));
  const project = useWorkspace.getState().projects.find((p) => p.id === session.projectId);
  const failed = failedChecks(status);
  const what =
    status.state === "waiting"
      ? "needs your input"
      : status.state === "error"
        ? "stopped with an error"
        : failed.length
          ? "finished, checks failed"
          : "finished";
  const checks = failed.map((c) => (c.summary ? `${c.name}: ${c.summary}` : c.name)).join(", ");
  void notify(`${agentName(status.agent)} ${what}`, [project?.name, session.title, status.message, checks].filter(Boolean).join(" · "));
}

// Looking at a terminal acknowledges it.
if (typeof window !== "undefined") {
  window.addEventListener("focus", () => {
    for (const id of Object.keys(useTerminals.getState().attention)) if (isWatching(id)) acknowledge(id);
  });
}

/**
 * What to do with terminal views when the session list changes: drop those
 * whose session the host no longer has, and attach again those a disconnect
 * cut off once it is back (`wasConnected` false). Nothing while disconnected:
 * the list is not known then.
 */
export function reconcileViews(
  views: { id: string; detached: boolean }[],
  state: { connected: boolean; sessions: Record<string, unknown> },
  wasConnected: boolean,
): { dispose: string[]; attach: string[] } {
  if (!state.connected) return { dispose: [], attach: [] };
  return {
    dispose: views.filter((v) => !state.sessions[v.id]).map((v) => v.id),
    attach: wasConnected ? [] : views.filter((v) => v.detached && state.sessions[v.id]).map((v) => v.id),
  };
}

type Handler = (e: PtyEvent) => void;
const handlers = new Map<string, Handler>();

export function subscribeSession(id: string, h: Handler): () => void {
  handlers.set(id, h);
  return () => {
    if (handlers.get(id) === h) handlers.delete(id);
  };
}

let started = false;
let markListening: () => void;
/** Resolves once host events are being received; attaching earlier would lose the replay. */
export const terminalsListening = new Promise<void>((r) => (markListening = r));

/** Starts listening at once; the session list waits for the workspace (`restored`) to sort into projects. */
export async function startTerminals(restored: Promise<void>): Promise<void> {
  if (started) return;
  started = true;
  await onPtyEvent((e) => {
    if (e.t === "disconnected") {
      useTerminals.setState({ connected: false, error: "Terminal host disconnected" });
      handlers.forEach((h) => h(e));
      return;
    }
    if (e.t === "agent") {
      onAgent(e.id, e.status);
      return;
    }
    if (e.t === "exit") {
      useTerminals.setState((s) => {
        const cur = s.sessions[e.id];
        return cur ? { sessions: { ...s.sessions, [e.id]: { ...cur, running: false, exitCode: e.code } } } : {};
      });
    }
    handlers.get(e.id)?.(e);
  });
  markListening();
  // Switching to a terminal (or showing the panel) acknowledges its agent.
  useWorkspace.subscribe(() => {
    for (const id of Object.keys(useTerminals.getState().attention)) if (isWatching(id)) acknowledge(id);
  });
  await restored;
  await syncSessions();
}

/** Reconciles the session list with the host and each project's tab order. */
export async function syncSessions(): Promise<void> {
  let list: SessionInfo[];
  try {
    list = await api.ptyList();
  } catch (e) {
    useTerminals.setState({ connected: false, error: errorMessage(e) });
    return;
  }
  // Terminals started by `haze agent` / `haze run` belong to the project their folder is in.
  const sessions = Object.fromEntries(list.map((s) => [s.id, s.projectId ? s : { ...s, projectId: projectForPath(s.cwd)?.id ?? null }]));
  useTerminals.setState({ sessions, connected: true, error: null });
  // Statuses the host kept while Haze was closed never came as events.
  for (const s of Object.values(sessions)) trackAgentSession(s.projectId, s.id, s.title, s.cwd, s.agent);
  const ws = useWorkspace.getState();
  for (const p of ws.projects) {
    const ui = ws.ui[p.id];
    if (!ui) continue;
    const mine = list.filter((s) => sessions[s.id].projectId === p.id).map((s) => s.id);
    const order = [...ui.terminalOrder.filter((id) => sessions[id]), ...mine.filter((id) => !ui.terminalOrder.includes(id))];
    const active = ui.activeTerminal && sessions[ui.activeTerminal] ? ui.activeTerminal : (order[0] ?? null);
    if (order.join() !== ui.terminalOrder.join() || active !== ui.activeTerminal) {
      ws.updateUi(p.id, { terminalOrder: order, activeTerminal: active });
    }
  }
}

export async function newTerminal(
  projectId: string,
  cwd: string,
  opts: { title?: string; command?: string[] } = {},
): Promise<string | null> {
  // Creating reconnects to the host, maybe a new one: its list then replaces the old.
  const reconnecting = !useTerminals.getState().connected;
  try {
    const info = await api.ptyCreate({
      projectId,
      cwd,
      cols: 120,
      rows: 30,
      title: opts.title ?? null,
      command: opts.command ?? null,
      // Programs that pick their colours by the terminal's background (Claude
      // Code's "auto" theme) read it here; without it they assume dark and
      // draw dark blocks on the light theme. Only new sessions see a change.
      env: [["COLORFGBG", useTheme.getState().mode === "light" ? "0;15" : "15;0"]],
    });
    useTerminals.setState((s) => ({ sessions: { ...s.sessions, [info.id]: info }, connected: true, error: null }));
    useWorkspace.getState().updateUi(projectId, (ui) => ({
      terminalOrder: [...ui.terminalOrder, info.id],
      activeTerminal: info.id,
      terminalVisible: true,
    }));
    // After the new tab is in the order, which the sync keeps.
    if (reconnecting) await syncSessions();
    return info.id;
  } catch (e) {
    useTerminals.setState({ error: errorMessage(e) });
    return null;
  }
}

/** Those of `ids` running a program, not just a shell at its prompt (asked fresh from the host). */
export async function busyTerminals(ids: string[]): Promise<string[]> {
  const fresh = await api.ptyList().catch(() => null);
  const byId = new Map((fresh ?? Object.values(useTerminals.getState().sessions)).map((s) => [s.id, s]));
  // An older host does not tell: then anything still running counts.
  return ids.filter((id) => {
    const s = byId.get(id);
    return !!s && (s.busy ?? s.running);
  });
}

export async function closeTerminal(projectId: string, id: string): Promise<void> {
  dismissAgentSession(projectId, id);
  try {
    await api.ptyClose(id);
  } catch (e) {
    console.warn("closing terminal failed", e);
  }
  useTerminals.setState((s) => {
    const sessions = { ...s.sessions };
    delete sessions[id];
    return { sessions };
  });
  useWorkspace.getState().updateUi(projectId, (ui) => {
    const idx = ui.terminalOrder.indexOf(id);
    const order = ui.terminalOrder.filter((t) => t !== id);
    const active =
      ui.activeTerminal === id ? (order[Math.max(0, Math.min(idx - 1, order.length - 1))] ?? null) : ui.activeTerminal;
    // Closing the last tab hides the panel rather than letting it spawn a fresh shell.
    return { terminalOrder: order, activeTerminal: active, ...(order.length === 0 && { terminalVisible: false }) };
  });
}
