// Typed wrappers around the Rust commands in src-tauri/src/lib.rs.
import { invoke, type Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface DirEntry {
  name: string;
  path: string;
  isDir: boolean;
  isSymlink: boolean;
  nestedUnder: string | null;
}

/** `*-invalid`: UTF-8 with a few invalid bytes, kept as U+F780–U+F7FF and saved back as those bytes. */
/** UnityYAMLMerge's premerge of a conflicted Unity YAML file: without conflicts all three are the merged file. */
export interface UnityPremerge {
  tool: string;
  conflicts: boolean;
  mine: string;
  base: string;
  theirs: string;
}

export type TextEncoding = "utf8" | "utf8-bom" | "utf16le" | "utf16be" | "windows1252" | "utf8-invalid" | "utf8-bom-invalid";
export type Eol = "lf" | "crlf";

/** The latest GitHub release compared with this build. */
export interface UpdateInfo {
  current: string;
  latest: string;
  /** The release page. */
  url: string;
  available: boolean;
}

/** How this copy updates: `brew` runs `haze update` in Terminal, `bundle` downloads in Haze, `manual` opens the release. */
export type InstallKind = "brew" | "bundle" | "manual";

export interface UpdateProgress {
  received: number;
  total: number;
}

export type FileContent =
  | { kind: "text"; content: string; encoding: TextEncoding; eol: Eol; mtime: number }
  | { kind: "binary"; size: number }
  | { kind: "tooLarge"; size: number };

export type WriteResult = { kind: "saved"; mtime: number } | { kind: "conflict"; mtime: number };

export type GitFileStatus =
  | "modified"
  | "added"
  | "deleted"
  | "renamed"
  | "untracked"
  | "ignored"
  | "conflict";

export interface GitStatus {
  isRepo: boolean;
  root: string | null;
  branch: string | null;
  files: Record<string, GitFileStatus>;
  /** The same status as the Commit window lists it. */
  changes: GitChange[];
}

export interface FsChange {
  root: string;
  dirs: string[];
  files: string[];
  created: string[];
  removed: string[];
  /** Too much changed: refresh everything. files/created/removed then list only sources and project files. */
  overflow: boolean;
  /** Events were dropped, so even those lists are incomplete. */
  lost: boolean;
  git: boolean;
}

export interface SessionSpec {
  projectId: string | null;
  cwd: string;
  cols: number;
  rows: number;
  title?: string | null;
  command?: string[] | null;
  env?: [string, string][];
}

export interface SessionInfo {
  id: string;
  projectId: string | null;
  cwd: string;
  title: string;
  pid: number | null;
  createdAt: number;
  running: boolean;
  exitCode: number | null;
  agent: AgentStatus | null;
  /** A program runs in it, beyond a shell at its prompt (from `ptyList`; absent from an older host). */
  busy?: boolean | null;
}

export type AgentState = "idle" | "working" | "waiting" | "done" | "error";

export interface AgentStatus {
  agent: HookAgent | string;
  state: AgentState;
  message: string | null;
  at: number;
  /** Checks its hooks ran when the turn ended (`haze report`); absent from an older host. */
  checks?: AgentCheck[];
  /** The agent's own conversation id (Claude Code, Codex, Command Code), used to resume it; absent otherwise. */
  sessionId?: string | null;
}

/** What an agent conversation was about, read from the agent's own transcript. */
export interface AgentSessionSummary {
  title: string | null;
  lastPrompt: string | null;
  prompts: number;
  updatedAt: number | null;
}

export interface AgentCheck {
  name: string;
  state: "running" | "ok" | "fail";
  summary: string | null;
}

export type GitProvider = "github" | "gitlab";

/** A GitHub/GitLab account from Settings; its token stays in the OS keychain. */
export interface GitAccount {
  id: string;
  provider: GitProvider;
  server: string;
  login: string;
  name: string | null;
  avatarUrl: string | null;
}

export interface GitAccountsInfo {
  accounts: GitAccount[];
  /** The github.com OAuth app built in; GitHub Enterprise needs its own. */
  githubClientId: string | null;
  /** The gitlab.com OAuth application built in; self-hosted GitLab needs its own. */
  gitlabClientId: string | null;
}

/** Open pull requests (GitHub) or merge requests (GitLab) of the repository's remote (see git_review.rs). */
export interface ReviewList {
  provider: GitProvider;
  /** The remote they are on, fetched from. */
  remote: string;
  repo: string;
  requests: ReviewRequest[];
}

export interface ReviewRequest {
  number: number;
  title: string;
  author: string;
  sourceBranch: string;
  targetBranch: string;
  draft: boolean;
  url: string;
  updatedAt: string;
  /** The ref on the remote holding the head commit (`refs/pull/12/head`). */
  headRef: string;
}

export interface DeviceCode {
  deviceCode: string;
  userCode: string;
  verificationUri: string;
  /** The page with the code filled in, when the server offers it (GitLab). */
  verificationUriComplete: string | null;
  interval: number;
  expiresIn: number;
  provider: GitProvider;
  server: string;
  clientId: string;
}

export interface HookStatus {
  installed: boolean;
  stale: boolean;
  configPath: string;
  conflict: string | null;
}

export type PtyEvent =
  | { t: "snapshot"; id: string; data: string; /** PTY [cols, rows]; absent from an older host. */ size?: [number, number] | null }
  | { t: "output"; id: string; data: string }
  | { t: "exit"; id: string; code: number | null }
  | { t: "agent"; id: string; status: AgentStatus | null }
  | { t: "disconnected" };

export type SearchContext =
  | "anywhere"
  | "inComments"
  | "inStrings"
  | "exceptComments"
  | "exceptStrings"
  | "exceptCommentsAndStrings";

export interface SearchQuery {
  query: string;
  isRegex: boolean;
  matchCase: boolean;
  wholeWord: boolean;
  context: SearchContext;
  replacement: string | null;
  preserveCase: boolean;
}

export interface SearchScope {
  dirs: string[];
  files: string[];
  fileMask: string | null;
  includeIgnored: boolean;
  /** `.csproj` files whose items are searched ("In Solution" without non-solution items). */
  projects?: string[];
  overrides: Record<string, string>;
}

export interface SearchMatch {
  start: number;
  end: number;
  line: number;
  column: number;
  endLine: number;
  endColumn: number;
  lineText: string;
  previewStart: number;
  previewEnd: number;
  replacement: string | null;
}

export interface FileMatches {
  path: string;
  mtime: number;
  hash: string;
  fromBuffer: boolean;
  matches: SearchMatch[];
}

export interface SearchResults {
  files: FileMatches[];
  totalMatches: number;
  filesSearched: number;
  truncated: boolean;
  cancelled: boolean;
}

export interface ReplaceTarget {
  path: string;
  hash: string;
  starts: number[];
}

export interface ReplaceOutcome {
  replaced: { path: string; count: number }[];
  skipped: { path: string; reason: string }[];
  undoId: number | null;
}

export interface FileHit {
  path: string;
  rel: string;
  score: number;
  nameIndices: number[];
}

export interface LaunchProfile {
  name: string;
  commandName: string;
  applicationUrl: string | null;
}

export interface DotnetProject {
  path: string;
  name: string;
  /** Listed in one of the solutions. */
  inSolution: boolean;
  isTest: boolean;
  runnable: boolean;
  launchProfiles: LaunchProfile[];
}

export interface DotnetInfo {
  dotnetVersion: string | null;
  solutions: string[];
  projects: DotnetProject[];
}

export interface BuildDiagnostic {
  severity: "error" | "warning";
  code: string | null;
  message: string;
  file: string | null;
  line: number | null;
  column: number | null;
  endLine: number | null;
  endColumn: number | null;
  project: string | null;
}

export type BuildEvent =
  | { t: "line"; id: number; text: string; diagnostic: BuildDiagnostic | null }
  | { t: "done"; id: number; code: number | null; cancelled: boolean; millis: number };

export type BuildVerb = "build" | "rebuild" | "clean" | "test" | "restore";

export type UnityLogType = "log" | "warning" | "error" | "exception" | "assert";

/** Diagnostics from Unity's compiler; no end positions. */
export type UnityDiagnostic = Omit<BuildDiagnostic, "endLine" | "endColumn">;

/** A message from the Unity Editor's `com.aprius.ide.haze` link (HazeLink.cs), or the link's own state. */
export type UnityMessage =
  | { t: "link"; connected: boolean }
  | { t: "state"; unity: string; playing: boolean; paused: boolean; compiling: boolean }
  | { t: "compileStarted" }
  | { t: "compileFinished"; messages: UnityDiagnostic[] }
  | { t: "log"; type: UnityLogType; message: string; stack: string | null }
  | { t: "clear" }
  | { t: "testRunStarted"; pattern: string }
  | { t: "testStarted"; fullName: string }
  | {
      t: "testFinished";
      fullName: string;
      name: string;
      status: TestStatus;
      duration: number;
      message: string | null;
      stack: string | null;
      output: string | null;
    }
  | { t: "testRunFinished"; passed: number; failed: number; skipped: number; error: string | null };

export type UnityCommand = "refresh" | "compile" | "play" | "pause" | "step";

/** What Haze sends Unity: a command, or one with arguments. */
export type UnityRequest =
  | { t: UnityCommand }
  /** Selects an asset (and the component `fileId` in it, when its scene is open) in Unity. */
  | { t: "show"; path: string; fileId: string | null }
  /** Runs the tests whose full names match the regex, in Edit and/or Play Mode as they are. */
  | { t: "runTests"; pattern: string };

export type TestStatus = "passed" | "failed" | "skipped" | "inconclusive";

/** A place in a scene, prefab or asset (unity_index.rs). */
export interface AssetUsage {
  path: string;
  line: number;
  object: string | null;
  /** Text: local file ids pass 2^53. */
  fileId: string | null;
}

/** What a GUID names in a Unity project (unity_index.rs). */
export interface GuidTarget {
  path: string;
  folder: boolean;
}

export interface AssetUsages {
  scripts: AssetUsage[];
  methods: Record<string, AssetUsage[]>;
}

/** A type or member of C# source (syntax.rs), shaped like LSP's DocumentSymbol; 0-based lines, UTF-16 columns. */
export interface OutlineSymbol {
  /** Plain: "Jump", "IFoo.Bar" (explicit implementation), "this[]". */
  name: string;
  /** LSP SymbolKind. */
  kind: number;
  /** The whole declaration, attributes included. */
  range: { start: { line: number; character: number }; end: { line: number; character: number } };
  /** The name. */
  selectionRange: { start: { line: number; character: number }; end: { line: number; character: number } };
  children: OutlineSymbol[];
}

type SourceRange = OutlineSymbol["range"];

/** A call in a method body (syntax.rs): a same-class method, or what an expensive operation is. */
export interface PerfCall {
  name: string;
  range: SourceRange;
}

/** A method with its calls, for Unity's performance-critical context (lib/unity/perf.ts). */
export interface PerfMethod {
  class: string;
  name: string;
  range: SourceRange;
  nameRange: SourceRange;
  coroutine: boolean;
  calls: PerfCall[];
  expensive: PerfCall[];
  /** `x == null` / `x != null`, with the type `x` is declared with ("Transform"). */
  nullChecks: { typeName: string; range: SourceRange }[];
  /** `grid[x, y]` on a multidimensional array. */
  arrayAccess: SourceRange[];
}

/** Null checks for the expression at a position (syntax/null_check.rs). */
export interface NullCheck {
  expression: string;
  /** The type it is declared with in the file, when that shows. */
  typeName: string | null;
  fixes: { title: string; range: SourceRange; text: string }[];
}

/** A string a script passes to Unity that names a tag, a layer, a scene… (syntax.rs). */
export interface UnityRef {
  kind: "tag" | "layer" | "axis" | "scene" | "sceneIndex" | "editorScene" | "resource" | "resourceFolder" | "animatorState" | "shader";
  value: string;
  range: SourceRange;
}

/** `Instantiate(prefab)` followed by setting the parent, which Instantiate could have done. */
export interface ParentAfterInstantiate {
  range: SourceRange;
  instantiate: SourceRange;
  /** What is instantiated, as written. */
  original: string;
  parent: string;
  /** Whether the world position stays; null when an expression decides. */
  world: boolean | null;
}

export interface UnityCode {
  refs: UnityRef[];
  setParent: ParentAfterInstantiate[];
}

export interface UnityAssembly {
  name: string;
  guid: string | null;
  path: string;
}

/** What a Unity project's settings and assets name (unity_data.rs). A null list could not be read: its check is skipped. */
export interface UnityProjectData {
  tags: string[] | null;
  layers: string[] | null;
  axes: string[] | null;
  buildScenes: { path: string; enabled: boolean }[] | null;
  /** Every scene: "Assets/Scenes/Main.unity". */
  scenes: string[];
  /** Assets in Resources folders by their path inside it, extension kept: "UI/Icon.png". */
  resources: string[];
  animatorStates: string[] | null;
  shaders: string[];
  assemblies: UnityAssembly[];
  /** Assemblies Unity compiled (Library/ScriptAssemblies). */
  compiled: string[];
  /** Whether every assembly a definition can reference is known. */
  assembliesComplete: boolean;
}

/** Messages from one Unity Editor, a burst at a time. */
export interface UnityEvent {
  root: string;
  events: UnityMessage[];
}

export interface ServerCommand {
  kind: "roslyn" | "csharp-ls";
  program: string;
  args: string[];
}

export type LspEvent = { t: "message"; server: number; message: unknown } | { t: "exit"; server: number; code: number | null; reason: string | null };

export interface LogQuery {
  limit: number;
  refs: string[];
  text: string | null;
  author: string | null;
  path: string | null;
  firstParent: boolean;
  /** Continue after this many commits, from `lanes` (a page's `next` and `lanes`). */
  skip?: number;
  lanes?: unknown;
}

export interface Commit {
  hash: string;
  parents: string[];
  author: string;
  email: string;
  time: number;
  refs: string[];
  subject: string;
}

export interface GraphEdge {
  from: number;
  to: number;
  color: number;
}

export interface GraphRow {
  lane: number;
  color: number;
  edges: GraphEdge[];
}

export interface LogPage {
  commits: Commit[];
  graph: GraphRow[];
  hasMore: boolean;
  next: number;
  lanes: unknown;
}

export type ChangeStatus = "modified" | "added" | "deleted" | "renamed" | "untracked" | "conflict";

export interface GitChange {
  rel: string;
  oldRel: string | null;
  status: ChangeStatus;
  staged: boolean;
}

export interface GitOutput {
  ok: boolean;
  code: number | null;
  stdout: string;
  stderr: string;
}

export interface ChangedFile {
  status: string;
  rel: string;
  oldRel: string | null;
}

export interface CommitDetails {
  hash: string;
  parents: string[];
  author: string;
  email: string;
  time: number;
  committer: string;
  commitTime: number;
  message: string;
  files: ChangedFile[];
}

export interface Branch {
  name: string;
  refname: string;
  hash: string;
  upstream: string | null;
  ahead: number;
  behind: number;
  current: boolean;
  kind: "local" | "remote" | "tag";
}

export interface BranchesInfo {
  current: string | null;
  detached: boolean;
  /** Commit HEAD points to (null before the first commit). */
  head: string | null;
  branches: Branch[];
  remotes: string[];
  operation: string | null;
}

export interface StashEntry {
  index: number;
  hash: string;
  time: number;
  message: string;
}

export interface BlameLine {
  line: number;
  hash: string;
  author: string;
  time: number;
  summary: string;
}

export interface RebaseStep {
  action: "pick" | "reword" | "edit" | "squash" | "fixup" | "drop";
  hash: string;
  message: string | null;
}

/** What a new worktree of a Unity project got from the main checkout (see unity_worktree.rs). */
export interface SeededWorktree {
  /** The Unity project inside the worktree, when the project is one. */
  unityRoot: string | null;
  cloned: string[];
  skipped: string | null;
}

/** The Unity project, one of its worktrees or a copy next to it (see unity_worktree.rs). */
export interface UnityProjectCopy {
  root: string;
  kind: "project" | "worktree" | "copy";
  branch: string | null;
  editor: { pid: number; version: string | null; pipeline: boolean; hazeLink: boolean } | null;
}

export interface Checkpoint {
  hash: string;
  time: number;
  label: string;
  /** Taken by an agent hook as the agent got a prompt. */
  auto?: boolean;
}

/** A project and/or file to open, from the command line (see cli_open.rs). */
export type HookAgent = "claude" | "codex" | "gemini" | "antigravity" | "opencode" | "deepcode" | "commandcode";

export type LimitAgent = "claude" | "codex" | "antigravity";

/** Remote approval (remote/mod.rs): what goes to the phone, and when. */
export interface RemoteSettings {
  enabled: boolean;
  when: "away" | "always";
  /** What counts as away: no input on the computer, or not using Haze. */
  presence: "computer" | "haze";
  idleMinutes: number;
  waitMinutes: number;
  notifyDone: boolean;
  details: boolean;
}

export interface RemoteBridgeStatus {
  version: string;
  pid: number;
  active: boolean;
  idleSecs: number | null;
  outOfHazeSecs: number | null;
  pending: number;
  lastError: string | null;
}

export interface RemoteDevice {
  id: string;
  name: string;
  created: number;
  lastSeen: number;
  push: boolean;
}

export interface RemoteWebState {
  enabled: boolean;
  port: number;
  url: string | null;
  devices: RemoteDevice[];
  pairCode: string | null;
  pairLink: string | null;
  pairQr: string | null;
  tailscale: boolean;
}

export interface RemoteState {
  settings: RemoteSettings;
  away: boolean;
  tokenSet: boolean;
  bot: string | null;
  pairedUser: string | null;
  paired: boolean;
  pairLink: string | null;
  pairCode: string | null;
  web: RemoteWebState;
  bridge: RemoteBridgeStatus | null;
}

export interface LimitWindow {
  usedPercent: number;
  resetsAt?: number | null;
}

export interface AgentLimit {
  agent: LimitAgent;
  fiveHour?: LimitWindow | null;
  sevenDay?: LimitWindow | null;
  updatedAt: number;
  source?: "hook" | "session" | "provider" | null;
  accountId?: string | null;
  label?: string | null;
}

export interface CodexQuota {
  accountId: string | null;
  limit: AgentLimit | null;
  error: string | null;
}

/** A model provider in OpenCode's global config (see opencode_config.rs). */
export interface OpenCodeProvider {
  id: string;
  name: string | null;
  npm: string | null;
  baseUrl: string | null;
  /** haze: a key file Haze wrote; env: keyEnv; file / inline: set by hand; none: OpenCode's own /connect or environment. */
  key: "haze" | "env" | "file" | "inline" | "none";
  keyEnv: string | null;
  models: string[];
}

export interface OpenCodeConfig {
  path: string;
  providers: OpenCodeProvider[];
  model: string | null;
  smallModel: string | null;
  /** Why Haze will not write the file. */
  conflict: string | null;
}

/** Fields left undefined are kept; an empty string or list removes one. */
export interface OpenCodeProviderInput {
  id: string;
  name?: string;
  npm?: string;
  baseUrl?: string;
  apiKey?: string;
  models?: string[];
}

export interface OpenRequest {
  project: string | null;
  file: string | null;
  line: number | null;
  column: number | null;
  /** A terminal `haze agent` / `haze run` started in `project`, to show. */
  terminal: string | null;
}

export const api = {
  takeOpenRequests: () => invoke<OpenRequest[]>("take_open_requests"),
  loadState: () => invoke<unknown>("load_state"),
  saveState: (value: unknown) => invoke<void>("save_state", { value }),

  listDir: (path: string, nest: boolean) => invoke<DirEntry[]>("list_dir", { path, nest }),
  readFile: (path: string) => invoke<FileContent>("read_file", { path }),
  writeFile: (path: string, content: string, encoding: TextEncoding, expectedMtime: number | null) =>
    invoke<WriteResult>("write_file", { path, content, encoding, expectedMtime }),
  createFile: (dir: string, name: string) => invoke<string>("create_file", { dir, name }),
  createDir: (dir: string, name: string) => invoke<string>("create_dir", { dir, name }),
  renamePath: (path: string, newName: string) => invoke<string>("rename_path", { path, newName }),
  trashPaths: (paths: string[]) => invoke<void>("trash_paths", { paths }),
  filesExist: (paths: string[]) => invoke<boolean[]>("files_exist", { paths }),
  copyPaths: (sources: string[], destDir: string) => invoke<string[]>("copy_paths", { sources, destDir }),
  movePaths: (sources: string[], destDir: string) => invoke<string[]>("move_paths", { sources, destDir }),
  /** Relative candidates are tried in `pid`'s current directory first, then in `cwds`. */
  resolvePaths: (cwds: string[], pid: number | null, candidates: string[]) =>
    invoke<(string | null)[]>("resolve_paths", { cwds, pid, candidates }),

  searchText: (id: number, query: SearchQuery, scope: SearchScope, maxMatches?: number) =>
    invoke<SearchResults>("search_text", { id, query, scope, maxMatches: maxMatches ?? null }),
  /** A search of its own generation, so it never cancels Find in Files (see textNav.ts). */
  searchNav: (id: number, query: SearchQuery, scope: SearchScope, maxMatches?: number) =>
    invoke<SearchResults>("search_nav", { id, query, scope, maxMatches: maxMatches ?? null }),
  cancelNav: (id: number) => invoke<void>("cancel_nav", { id }),
  replaceInFiles: (query: SearchQuery, targets: ReplaceTarget[]) =>
    invoke<ReplaceOutcome>("replace_in_files", { query, targets }),
  undoReplace: (id: number) => invoke<{ path: string; reason: string }[]>("undo_replace", { id }),
  findFiles: (root: string, query: string, limit?: number, includeIgnored = false) =>
    invoke<FileHit[]>("find_files", { root, query, limit: limit ?? null, includeIgnored }),
  readImage: (path: string) => invoke<{ mime: string; base64: string }>("read_image", { path }),
  /** A file's bytes, unencoded (background images and videos). */
  readMedia: (path: string) => invoke<ArrayBuffer>("read_media", { path }),
  /** Copies a background video into the app's cache (or, with null, drops it); the copy's path. */
  cacheBackdrop: (path: string | null) => invoke<string | null>("cache_backdrop", { path }),
  /** Turns system glass on or off in every window; whether it is on (never where the system has none). */
  setGlass: (on: boolean, dark: boolean) => invoke<boolean>("set_glass", { on, dark }),
  /** Whether this system draws glass behind windows: macOS, Windows 11. */
  glassSupported: () => invoke<boolean>("glass_supported"),
  /** A loopback URL that plays a cached background video. */
  mediaUrl: (path: string) => invoke<string>("media_url", { path }),
  /** The images and videos in a rotating background's folder, at its top and in its days and nights folders. */
  listBackdropFolder: (folder: string) =>
    invoke<{ root: string[]; day: string[]; night: string[] }>("list_backdrop_folder", { folder }),
  clipboardFilePaths: () => invoke<string[]>("clipboard_file_paths"),
  clipboardWriteText: (text: string) => invoke<void>("clipboard_write_text", { text }),

  readLines: (requests: { path: string; lines: number[] }[]) => invoke<string[][]>("read_lines", { requests }),

  agentHooksStatus: (agent: HookAgent) => invoke<HookStatus>("agent_hooks_status", { agent }),
  agentHooksInstall: (agent: HookAgent) => invoke<HookStatus>("agent_hooks_install", { agent }),
  agentHooksUninstall: (agent: HookAgent) => invoke<HookStatus>("agent_hooks_uninstall", { agent }),
  agentLimits: () => invoke<AgentLimit[]>("agent_limits"),
  agentSessionSummary: (agent: string, sessionId: string) => invoke<AgentSessionSummary | null>("agent_session_summary", { agent, sessionId }),
  refreshCodexQuota: () => invoke<CodexQuota | null>("refresh_codex_quota"),
  agentLimitsReport: (limit: AgentLimit) => invoke<AgentLimit[]>("agent_limits_report", { limit }),
  opencodeConfig: () => invoke<OpenCodeConfig>("opencode_config"),
  opencodeSaveProvider: (input: OpenCodeProviderInput) => invoke<OpenCodeConfig>("opencode_save_provider", { input }),
  opencodeRemoveProvider: (id: string) => invoke<OpenCodeConfig>("opencode_remove_provider", { id }),
  opencodeSetModels: (model: string, smallModel: string) => invoke<OpenCodeConfig>("opencode_set_models", { model, smallModel }),
  opencodeFetchModels: (baseUrl: string, apiKey: string | null, id: string, npm: string) =>
    invoke<string[]>("opencode_fetch_models", { baseUrl, apiKey, id, npm }),

  gitLog: (root: string, query: LogQuery) => invoke<LogPage>("git_log", { root, query }),
  gitToplevel: (root: string) => invoke<string>("git_toplevel", { root }),
  gitCommit: (root: string, message: string, paths: string[], amend: boolean) =>
    invoke<GitOutput>("git_commit", { root, message, paths, amend }),
  generateCommitMessage: (root: string, paths: string[], request: { command: string; model: string; prompt: string; timeoutSecs: number }) =>
    invoke<string>("generate_commit_message", { root, paths, request }),
  opencodeCliModels: () => invoke<string[]>("opencode_cli_models"),
  gitRollback: (root: string, paths: string[]) => invoke<void>("git_rollback", { root, paths }),
  gitCommitDetails: (root: string, hash: string) => invoke<CommitDetails>("git_commit_details", { root, hash }),
  gitImageAt: (root: string, rev: string, rel: string) => invoke<{ mime: string; base64: string } | null>("git_image_at", { root, rev, rel }),
  gitFileAt: (root: string, rev: string, rel: string) => invoke<string | null>("git_file_at", { root, rev, rel }),
  /** Rider's merge of Unity scenes, prefabs and other Unity YAML; null when it does not apply. */
  unityYamlMerge: (root: string, rel: string) => invoke<UnityPremerge | null>("unity_yaml_merge", { root, rel }),
  gitBranches: (root: string) => invoke<BranchesInfo>("git_branches", { root }),
  gitStashes: (root: string) => invoke<StashEntry[]>("git_stashes", { root }),
  /** Blame of the disk file, of `contents` (unsaved text) or, with `rev`, of the file as committed there. */
  gitBlame: (root: string, rel: string, contents: string | null, encoding: TextEncoding | null, rev: string | null = null) =>
    invoke<BlameLine[]>("git_blame", { root, rel, contents, encoding, rev }),
  gitRun: (root: string, args: string[]) => invoke<GitOutput>("git_run", { root, args }),
  gitAccounts: () => invoke<GitAccountsInfo>("git_accounts"),
  gitReviewRequests: (root: string) => invoke<ReviewList>("git_review_requests", { root }),
  gitAccountLogin: (provider: GitProvider, server: string, token: string) =>
    invoke<GitAccount>("git_account_login", { provider, server, token }),
  gitAccountRemove: (id: string) => invoke<void>("git_account_remove", { id }),
  /** `clientId`: a self-hosted GitLab's OAuth application; empty for the one built in. */
  gitDeviceStart: (provider: GitProvider, server: string, clientId: string) =>
    invoke<DeviceCode>("git_device_start", { provider, server, clientId }),
  gitDevicePoll: (code: DeviceCode) => invoke<GitAccount>("git_device_poll", { code }),
  gitDeviceCancel: () => invoke<void>("git_device_cancel"),
  gitRebaseInteractive: (root: string, base: string | null, steps: RebaseStep[]) =>
    invoke<GitOutput>("git_rebase_interactive", { root, base, steps }),
  gitCheckpoint: (root: string, label: string) => invoke<string>("git_checkpoint", { root, label }),
  gitCheckpoints: (root: string) => invoke<Checkpoint[]>("git_checkpoints", { root }),
  gitChangesSince: (root: string, checkpoint: string) => invoke<ChangedFile[]>("git_changes_since", { root, checkpoint }),
  gitRestoreCheckpoint: (root: string, checkpoint: string, paths: string[]) => invoke<void>("git_restore_checkpoint", { root, checkpoint, paths }),
  remoteState: () => invoke<RemoteState>("remote_state"),
  remoteSetSettings: (settings: RemoteSettings) => invoke<RemoteState>("remote_set_settings", { settings }),
  remoteSetAway: (on: boolean) => invoke<RemoteState>("remote_set_away", { on }),
  remoteTelegramToken: (token: string) => invoke<RemoteState>("remote_telegram_token", { token }),
  remoteUnpair: (forgetBot: boolean) => invoke<RemoteState>("remote_unpair", { forgetBot }),
  remoteTest: () => invoke<void>("remote_test"),
  remoteWebSet: (enabled: boolean, port: number, url: string | null) => invoke<RemoteState>("remote_web_set", { enabled, port, url }),
  remoteWebPair: () => invoke<RemoteState>("remote_web_pair"),
  remoteWebRemoveDevice: (id: string) => invoke<RemoteState>("remote_web_remove_device", { id }),
  remoteWebTailscale: () => invoke<RemoteState>("remote_web_tailscale"),
  autoCheckpointsGet: () => invoke<boolean>("auto_checkpoints_get"),
  autoCheckpointsSet: (on: boolean) => invoke<void>("auto_checkpoints_set", { on }),
  gitDeleteCheckpoints: (root: string) => invoke<void>("git_delete_checkpoints", { root }),
  gitFingerprints: (root: string, rels: string[]) => invoke<(string | null)[]>("git_fingerprints", { root, rels }),

  dotnetInfo: (root: string) => invoke<DotnetInfo>("dotnet_info", { root }),
  buildStart: (verb: BuildVerb, target: string | null, cwd: string) => invoke<number>("build_start", { verb, target, cwd }),
  buildCancel: (id: number) => invoke<void>("build_cancel", { id }),
  unityConnect: (root: string) => invoke<boolean>("unity_connect", { root }),
  unityDisconnect: (root: string) => invoke<void>("unity_disconnect", { root }),
  unitySend: (root: string, message: UnityRequest) => invoke<boolean>("unity_send", { root, message }),
  unityClasses: (root: string) => invoke<Record<string, string[]>>("unity_classes", { root }),
  unityAssetUsages: (root: string, script: string, classes: string[]) => invoke<AssetUsages>("unity_asset_usages", { root, script, classes }),
  unityGuidPath: (root: string, guid: string) => invoke<GuidTarget | null>("unity_guid_path", { root, guid }),
  unityGuidUsages: (root: string, guid: string) => invoke<AssetUsage[]>("unity_guid_usages", { root, guid }),
  unityWarmIndex: (root: string) => invoke<void>("unity_warm_index", { root }),
  unityProjectData: (root: string) => invoke<UnityProjectData>("unity_project_data", { root }),
  /** Adds a script no generated `.csproj` lists to its assembly's project; the project changed, or null. */
  unityAddToProject: (root: string, file: string) => invoke<string | null>("unity_add_to_project", { root, file }),
  unityProjectCopies: (project: string) => invoke<UnityProjectCopy[]>("unity_project_copies", { project }),
  unityOpenEditor: (project: string, root: string) => invoke<void>("unity_open_editor", { project, root }),
  unitySeedWorktree: (project: string, repoRoot: string, worktree: string) =>
    invoke<SeededWorktree>("unity_seed_worktree", { project, repoRoot, worktree }),
  csharpOutline: (text: string) => invoke<OutlineSymbol[]>("csharp_outline", { text }),
  csharpPerf: (text: string) => invoke<PerfMethod[]>("csharp_perf", { text }),
  csharpUnity: (text: string) => invoke<UnityCode>("csharp_unity", { text }),
  csharpNullCheck: (text: string, position: SourceRange["start"], indent: string) => invoke<NullCheck | null>("csharp_null_check", { text, position, indent }),
  lspFindServer: () => invoke<ServerCommand | null>("lsp_find_server"),
  lspStart: (cwd: string) => invoke<{ id: number; kind: ServerCommand["kind"] }>("lsp_start", { cwd }),
  lspSend: (id: number, message: unknown) => invoke<void>("lsp_send", { id, message }),
  lspStop: (id: number) => invoke<void>("lsp_stop", { id }),

  gitStatus: (dir: string) => invoke<GitStatus>("git_status", { dir }),
  /** Status of `paths` only (absolute, under `top`, the root a full status returned). */
  gitStatusPaths: (top: string, paths: string[]) => invoke<GitStatus>("git_status_paths", { top, paths }),
  watchProject: (root: string) => invoke<void>("watch_project", { root }),
  unwatchProject: (root: string) => invoke<void>("unwatch_project", { root }),

  checkUpdate: () => invoke<UpdateInfo>("check_update"),
  updateInstallKind: () => invoke<InstallKind>("update_install_kind"),
  updateInTerminal: () => invoke<void>("update_in_terminal"),
  installUpdate: (onProgress: Channel<UpdateProgress>) => invoke<void>("install_update", { onProgress }),
  /** Exits Haze; the new version starts once it is gone. */
  relaunchUpdated: () => invoke<void>("relaunch_updated"),

  ptyList: () => invoke<SessionInfo[]>("pty_list"),
  ptyCreate: (spec: SessionSpec) => invoke<SessionInfo>("pty_create", { spec }),
  ptyAttach: (id: string) => invoke<void>("pty_attach", { id }),
  ptyDetach: (id: string) => invoke<void>("pty_detach", { id }),
  ptyWrite: (id: string, data: string) => invoke<void>("pty_write", { id, data }),
  ptyResize: (id: string, cols: number, rows: number) => invoke<void>("pty_resize", { id, cols, rows }),
  ptyClose: (id: string) => invoke<void>("pty_close", { id }),
};

/** Haze › Check for Updates… in the app menu (macOS). */
export function onCheckUpdatesMenu(cb: () => void): Promise<UnlistenFn> {
  return listen("app://check-updates", () => cb());
}

/**
 * The mouse's back or forward button, on macOS: WKWebView does not give the
 * page those buttons, so the native side reports them, with the label of the
 * window clicked in.
 */
export function onMouseNav(cb: (e: { label: string | null; forward: boolean }) => void): Promise<UnlistenFn> {
  return listen<{ label: string | null; forward: boolean }>("app://mouse-nav", (e) => cb(e.payload));
}

/** Whether any Haze window has focus, when that changes. */
export function onAppActive(cb: (active: boolean) => void): Promise<UnlistenFn> {
  return listen<boolean>("app://active", (e) => cb(e.payload));
}

export function onOpenRequest(cb: () => void): Promise<UnlistenFn> {
  return listen("app://open", () => cb());
}

export function onFsChange(cb: (c: FsChange) => void): Promise<UnlistenFn> {
  return listen<FsChange>("fs://changed", (e) => cb(e.payload));
}

export function onBuildEvent(cb: (e: BuildEvent) => void): Promise<UnlistenFn> {
  return listen<BuildEvent>("build://event", (e) => cb(e.payload));
}

export function onUnityEvent(cb: (e: UnityEvent) => void): Promise<UnlistenFn> {
  return listen<UnityEvent>("unity://event", (e) => cb(e.payload));
}

export function onLspEvent(cb: (e: LspEvent) => void): Promise<UnlistenFn> {
  return listen<LspEvent>("lsp://event", (e) => cb(e.payload));
}

export function onPtyEvent(cb: (e: PtyEvent) => void): Promise<UnlistenFn> {
  return listen<PtyEvent>("pty://event", (e) => cb(e.payload));
}

export function errorMessage(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
