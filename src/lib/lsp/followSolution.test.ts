import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const server = vi.hoisted(() => ({ sent: [] as { method: string; params: unknown }[], starts: 0 }));
vi.mock("../../components/Overlays", () => ({ toast: () => {} }));
// No model is open, and what is registered with Monaco is never asked.
vi.mock("../monaco", () => {
  const anything: unknown = new Proxy(function () {}, { get: (_, key) => (key === "getModels" ? () => [] : key === "then" ? undefined : anything), apply: () => ({ dispose() {} }) });
  return { monaco: { editor: anything, languages: anything, Uri: { file: (p: string) => `file://${p}`, parse: anything }, Emitter: class { event = () => {}; fire() {} } } };
});
vi.mock("./client", () => ({
  LspError: class extends Error {},
  LspClient: {
    attach: async () => ({
      alive: true,
      onRequest() {},
      onNotification() {},
      onExit() {},
      request: async () => ({ capabilities: {} }),
      notify: async (method: string, params: unknown) => void server.sent.push({ method, params }),
      shutdown: async () => {},
    }),
  },
}));
vi.mock("../ipc", async (original) => ({
  ...(await original<typeof import("../ipc")>()),
  api: { lspFindServer: async () => "roslyn", lspStart: async () => (server.starts++, { id: 1, kind: "roslyn" }) },
}));

import { useDotnet } from "../../store/dotnet";
import { CsharpSession, csharpProjectsChanged, startCsharp, stopCsharp } from "./csharp";

const list = (...inSolution: string[]) => {
  const project = (path: string, listed: boolean) => ({ path, name: path, inSolution: listed, isTest: false, runnable: false, launchProfiles: [] });
  const projects = [...inSolution.map((p) => project(p, true)), project("/u/Assets/Other.gen.csproj", false)];
  useDotnet.setState({ info: { p: { dotnetVersion: "10", solutions: ["/u/u.sln"], projects } } });
  csharpProjectsChanged("p");
};
const opened = () => server.sent.filter((m) => m.method === "project/open").map((m) => m.params);

describe("the solution changing while Roslyn runs", () => {
  beforeEach(async () => {
    vi.useFakeTimers();
    server.sent = [];
    server.starts = 0;
    vi.spyOn(CsharpSession.prototype, "syncAllModels").mockImplementation(() => {});
    list("/u/Game.csproj", "/u/Wingman.csproj");
    await startCsharp("p", "/u");
  });
  afterEach(async () => {
    await stopCsharp("p");
    vi.useRealTimers();
  });

  it("opens an added project once", async () => {
    list("/u/Game.csproj", "/u/Wingman.csproj");
    expect(opened()).toEqual([]);
    list("/u/Game.csproj", "/u/Wingman.csproj", "/u/New.csproj");
    list("/u/Game.csproj", "/u/Wingman.csproj", "/u/New.csproj");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(opened()).toEqual([{ projects: ["file:///u/New.csproj"] }]);
    expect(server.starts).toBe(1);
  });

  it("starts again once when a project was renamed", async () => {
    list("/u/Game.csproj");
    list("/u/Game.csproj", "/u/WorldEditor.Wingman.csproj");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(server.starts).toBe(2);
    list("/u/Game.csproj", "/u/WorldEditor.Wingman.csproj");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(server.starts).toBe(2);
    expect(opened()).toEqual([]);
  });

  it("ignores a project missing only while it is rewritten", async () => {
    list("/u/Game.csproj");
    list("/u/Game.csproj", "/u/Wingman.csproj");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(server.starts).toBe(1);
  });

  it("does not start again a server stopped meanwhile", async () => {
    list("/u/Game.csproj");
    await stopCsharp("p");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(server.starts).toBe(1);
  });
});
