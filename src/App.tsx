import { getCurrentWindow } from "@tauri-apps/api/window";
import { editorconfigChanged } from "./lib/editorconfig";
import { useEffect, useRef } from "react";
import { EditorArea, EditorWindows, revealInTree, runEditorShortcut, saveAll, selectedText, triggerEditorAction } from "./components/EditorArea";
import { activeTabOf, focusMain } from "./lib/editorLayout";
import { FileTree, ProjectViewHeader } from "./components/FileTree";
import { FindInFiles } from "./components/FindInFiles";
import { SearchEverywhere } from "./components/SearchEverywhere";
import { Backdrop } from "./components/Backdrop";
// Rotates the background through a folder, if one is set.
import "./lib/backdropRotate";
import { glowRef } from "./lib/ambient";
import { ContextMenu, Dialogs, externalWindows, inDoc, keyboardIn, setAppShortcuts, Toasts } from "./components/Overlays";
import { ProjectRail, Splitter, StatusBar, toggleBottom, UpdateProgressCard, Welcome } from "./components/Shell";
import { BuildPanel } from "./components/BuildPanel";
import { EditorsPanel, TestsPanel, UnityPanel } from "./components/UnityPanel";
import { CommitWindow } from "./components/CommitPanel";
import { DiffWindow } from "./components/DiffView";
import { BranchesPopup, openBranchesPopup, openPullDialog, openPushDialog, openReviewPopup, PullDialog, PushDialog, ReviewPopup, updateProject } from "./components/GitDialogs";
import { FindPanel } from "./components/FindPanel";
import { GitPanel } from "./components/GitPanel";
import { ConflictsDialog } from "./components/ConflictsDialog";
import { RebaseDialog } from "./components/RebaseDialog";
import { openSettings, SettingsDialog } from "./components/SettingsDialog";
import { refreshRepo } from "./store/git";
import { runConfig, runConfigs, TitleBar } from "./components/RunBar";
import { TerminalPanel, toggleTerminal } from "./components/TerminalPanel";
import { UsagesPopup } from "./components/UsagesPopup";
import { csharpProjectsChanged, notifyFileChanges, startCsharp, stopCsharp } from "./lib/lsp/csharp";
import { invalidateTextNav } from "./lib/textNav";
import { loadDotnetInfo, useDotnet } from "./store/dotnet";
import { buildProject, startUnityLink, stopUnityLink, unityFilesChanged, useUnity } from "./store/unity";
import { unityFilesChangedForCode, warmUnityIndex } from "./lib/unity/scripts";
import { handleDiskChanges } from "./lib/buffers";
import { isMac, isRecordingKeys, matches, type Command } from "./lib/keymap";
import { navigate } from "./store/navigation";
import { api, onCheckUpdatesMenu, onFsChange, onMouseNav, onOpenRequest, type OpenRequest } from "./lib/ipc";
import { basename, dirname } from "./lib/path";
import { resetZoom, zoomIn, zoomOut } from "./lib/zoom";
import { restore } from "./store/persist";
import { startTerminals, syncSessions } from "./store/terminals";
import { affectsGit, handleFsChange, refreshGit, useTree } from "./store/tree";
import { checkForUpdates, startUpdateChecks } from "./store/updates";
import { editorWindowAt, openCommitWindow, openFindInFiles, openSearchEverywhere, toggleCommitWindow, toggleSeIncludeAll, useUi } from "./store/ui";
import { projectForPath, useWorkspace, type BottomTab, type Project } from "./store/workspace";

function ProjectView({ project }: { project: Project }) {
  const ui = useWorkspace((s) => s.ui[project.id]);
  const updateUi = useWorkspace((s) => s.updateUi);
  if (!ui) return null;
  return (
    <div className="project-view">
      <div className="main-row">
        {ui.sidebarVisible && (
          <>
            <div ref={glowRef} className="sidebar" style={{ width: ui.sidebarWidth }}>
              <ProjectViewHeader project={project} onHide={() => updateUi(project.id, { sidebarVisible: false })} />
              <FileTree project={project} />
            </div>
            <Splitter vertical value={ui.sidebarWidth} min={160} max={800} onChange={(v) => updateUi(project.id, { sidebarWidth: v })} />
          </>
        )}
        <div ref={glowRef} className="center">
          <EditorArea project={project} />
        </div>
        {ui.terminalVisible && (
          <>
            <Splitter
              vertical
              value={ui.terminalWidth}
              min={280}
              max={Math.max(400, window.innerWidth - 360)}
              invert
              onChange={(v) => updateUi(project.id, { terminalWidth: v })}
            />
            <div ref={glowRef} className="side-dock" style={{ width: ui.terminalWidth }}>
              <TerminalPanel project={project} />
            </div>
          </>
        )}
      </div>
      {ui.bottomVisible && (
        <>
          <Splitter
            vertical={false}
            value={ui.bottomHeight}
            min={100}
            max={Math.max(200, window.innerHeight - 160)}
            invert
            onChange={(v) => updateUi(project.id, { bottomHeight: v })}
          />
          <div ref={glowRef} className="bottom" style={{ height: ui.bottomHeight }}>
            <BottomPanel project={project} tab={ui.bottomTab} />
          </div>
        </>
      )}
    </div>
  );
}

function BottomPanel({ project, tab }: { project: Project; tab: BottomTab }) {
  const unity = useUnity((s) => !!s.projects[project.id]);
  if (tab === "git") return <GitPanel project={project} />;
  if (tab === "find") return <FindPanel project={project} />;
  if (tab === "unity" && unity) return <UnityPanel project={project} />;
  if (tab === "tests" && unity) return <TestsPanel project={project} />;
  if (tab === "editors" && unity) return <EditorsPanel project={project} />;
  return <BuildPanel project={project} />;
}

/** Directory of the item selected in the Project view, for "Find in Directory". */
function selectedTreeDir(project: Project): string | null {
  const sel = useTree.getState().selection[project.id]?.[0];
  if (!sel || document.activeElement?.closest(".file-tree") == null) return null;
  const st = useTree.getState().dirs[sel];
  return st ? sel : null;
}

// Not `instanceof Element`: a detached window's elements are another window's Elements.
const inTerminal = (e: KeyboardEvent) => (e.target as Partial<Element> | null)?.closest?.(".xterm") != null;

/** Each window with app-wide shortcuts, and the project it shows: where the mouse's back and forward buttons navigate. */
const navWindows = new Map<Window, () => Project | null>();

/** The mouse's back or forward button on macOS, in the window `label`. */
function onNativeMouseNav({ label, forward }: { label: string | null; forward: boolean }) {
  const win = [...externalWindows].find(([, l]) => l === label)?.[0] ?? window;
  const project = (navWindows.get(win) ?? navWindows.get(window))?.();
  if (project) navigate(project.id, forward ? 1 : -1);
}

/**
 * App-wide shortcuts, on the main window and on each detached editor window:
 * for `projectOf()` there, the project the window shows. They run in the
 * capture phase so Monaco and xterm cannot swallow them. Returns their removal.
 */
function installShortcuts(win: Window, projectOf: () => Project | null): () => void {
  let lastShift = 0;
  let otherKey = false;
  const popupOpen = () => {
    const ui = useUi.getState();
    return ui.searchEverywhere.open || ui.findInFiles.open;
  };
  const onCapture = (e: KeyboardEvent) => {
    if (e.key !== "Shift") otherKey = true;
    // Popups it opens show in this window, for its project (see popupHost).
    keyboardIn(win.document);
    const project = projectOf();
    const is = (cmd: Command) => matches(e, cmd);
    let handled = true;
    if (is("searchEverywhere")) openSearchEverywhere("all");
    else if (is("gotoFile")) openSearchEverywhere("files");
    else if (is("settings")) openSettings();
    else if (is("zoomIn")) zoomIn();
    else if (is("zoomOut")) zoomOut();
    else if (is("resetZoom")) resetZoom();
    // Monaco does not always receive Shift+F6 (WebKitGTK); route it to Rename ourselves.
    else if (is("rename") && triggerEditorAction("haze.rename")) {
      /* handled */
    }
    // Monaco only knows the default; a shortcut set in Settings › Keymap comes through here.
    else if (is("copyContext") && triggerEditorAction("haze.copyContext")) {
      /* handled */
    }
    // Capture phase: Monaco binds Alt+F12 to Peek Definition on Windows and macOS.
    else if (is("terminal") && project) toggleTerminal(project.id);
    else if (is("push") && project) openPushDialog(project);
    else if (is("pull") && project) openPullDialog(project);
    else if (is("commit") && project) openCommitWindow(project.id);
    else if (is("updateProject") && project) void updateProject(project);
    else if (is("branches") && project) openBranchesPopup(project);
    else if (is("reviewRequest") && project) openReviewPopup(project);
    else if (is("commitView") && project) toggleCommitWindow(project.id);
    else if (is("gitView") && project) toggleBottom(project.id, "git");
    else if (is("build") && project) void buildProject(project.id, project.path);
    else if (is("run") && project) {
      const configs = runConfigs(useDotnet.getState().info[project.id]);
      const id = useWorkspace.getState().ui[project.id]?.runConfig;
      const cfg = configs.find((c) => c.id === id) ?? configs[0];
      if (cfg) void runConfig(project, cfg);
    } else if (is("findAction")) openSearchEverywhere("actions");
    else if (is("recentFiles") && project) openSearchEverywhere("files", "");
    else if ((is("findInFiles") || is("replaceInFiles")) && project) {
      openFindInFiles({ replace: is("replaceInFiles"), query: selectedText(), directory: selectedTreeDir(project) });
    }
    // Not in a terminal, where Ctrl+Alt+arrows and Cmd+[ go to the shell.
    else if ((is("navigateBack") || is("navigateForward")) && project && !inTerminal(e)) {
      navigate(project.id, is("navigateBack") ? -1 : 1);
    } else if (is("selectInProject") && project) {
      const ui = useWorkspace.getState().ui[project.id];
      const tab = ui && activeTabOf(ui);
      if (tab) revealInTree(project, tab);
    } else handled = false;
    if (handled) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  const onDown = (e: KeyboardEvent) => {
    if (e.key === "Shift" && !e.repeat) otherKey = false;
  };
  const onUp = (e: KeyboardEvent) => {
    if (e.key !== "Shift" || otherKey || isRecordingKeys()) return;
    const now = Date.now();
    // Double Shift: two lone Shift presses within 350 ms. Again in Search
    // Everywhere toggles "Include non-solution items".
    if (now - lastShift < 350 && useUi.getState().searchEverywhere.open) {
      lastShift = 0;
      toggleSeIncludeAll();
    } else if (now - lastShift < 350 && !popupOpen()) {
      lastShift = 0;
      keyboardIn(win.document);
      openSearchEverywhere("all");
    } else {
      lastShift = now;
    }
  };
  // The mouse's back and forward buttons (3 and 4): Back and Forward, not the
  // webview's own history. macOS reports them natively (see onMouseNav).
  const onMouse = (e: MouseEvent) => {
    if (e.button !== 3 && e.button !== 4) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.type !== "mouseup" || isMac) return;
    const project = projectOf();
    if (project) navigate(project.id, e.button === 3 ? -1 : 1);
  };
  const mouseEvents = ["mousedown", "mouseup", "auxclick"] as const;
  navWindows.set(win, projectOf);
  win.addEventListener("keydown", onDown, true);
  win.addEventListener("keydown", onCapture, true);
  win.addEventListener("keyup", onUp, true);
  for (const t of mouseEvents) win.addEventListener(t, onMouse, true);
  return () => {
    if (navWindows.get(win) === projectOf) navWindows.delete(win);
    win.removeEventListener("keydown", onDown, true);
    win.removeEventListener("keydown", onCapture, true);
    win.removeEventListener("keyup", onUp, true);
    for (const t of mouseEvents) win.removeEventListener(t, onMouse, true);
  };
}

// In a detached editor window, for its project.
setAppShortcuts((win) =>
  installShortcuts(win, () => {
    const at = editorWindowAt(win.document);
    return useWorkspace.getState().projects.find((p) => p.id === at?.projectId && p.open) ?? null;
  }),
);

function useGlobalShortcuts(project: Project | null) {
  useEffect(() => installShortcuts(window, () => project), [project]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const ws = useWorkspace.getState();
      if (matches(e, "saveAll")) {
        e.preventDefault();
        void saveAll();
        return;
      }
      if (!project) return;
      const ui = ws.ui[project.id];
      if (!ui) return;
      if (matches(e, "projectView")) {
        e.preventDefault();
        const inTree = (document.activeElement as HTMLElement | null)?.closest(".file-tree");
        ws.updateUi(project.id, { sidebarVisible: !(ui.sidebarVisible && inTree) });
        requestAnimationFrame(() => (document.querySelector(".tree-scroll") as HTMLElement | null)?.focus());
        return;
      }
      // Close Tab, Next Tab, splits… in the active group.
      if (runEditorShortcut(e, project.id)) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [project]);
}

function openRequested(req: OpenRequest) {
  const ws = useWorkspace.getState();
  if (req.terminal && req.project) {
    // The terminal joins the project its folder is in, or opens the folder (a new worktree).
    const id = ws.addProject(projectForPath(req.project)?.path ?? req.project);
    const terminal = req.terminal;
    void syncSessions().then(() => ws.updateUi(id, { activeTerminal: terminal, terminalVisible: true }));
    return;
  }
  const owner = req.file && !req.project ? projectForPath(req.file) : null;
  const root = req.project ?? owner?.path ?? (req.file ? dirname(req.file) : null);
  if (!root) return;
  const id = ws.addProject(root);
  if (req.file) ws.openFile(id, req.file, req.line ? { line: req.line, column: req.column ?? 1 } : {});
}

/** Projects whose C# support and Unity index were started (shown since Haze started). */
const started = new Set<string>();

export default function App() {
  const loaded = useWorkspace((s) => s.loaded);
  const projects = useWorkspace((s) => s.projects);
  const activeId = useWorkspace((s) => s.activeProjectId);
  const active = projects.find((p) => p.id === activeId && p.open) ?? null;
  const activeTab = useWorkspace((s) => (activeId && s.ui[activeId] ? activeTabOf(s.ui[activeId]) : null));
  // Opened from a detached editor window: there, for its project.
  const popupHost = useUi((s) => s.popupHost);
  const hostProject = projects.find((p) => p.id === popupHost.projectId && p.open) ?? active;
  const commitId = useUi((s) => s.commitWindow);
  const commitProject = projects.find((p) => p.id === commitId && p.open) ?? null;

  useEffect(() => {
    void startTerminals(restore());
  }, []);

  useEffect(() => (loaded ? startUpdateChecks() : undefined), [loaded]);

  // Back in the main window from a detached editor window: files opened here go to the main window.
  useEffect(() => {
    if (!active) return;
    const onFocus = () => {
      const ui = useWorkspace.getState().ui[active.id];
      if (ui && focusMain(ui) !== ui) useWorkspace.getState().editors(active.id, focusMain);
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [active]);

  useEffect(() => {
    const un = onCheckUpdatesMenu(() => void checkForUpdates(true));
    return () => void un.then((f) => f());
  }, []);

  useEffect(() => {
    if (!isMac) return;
    const un = onMouseNav(onNativeMouseNav);
    return () => void un.then((f) => f());
  }, []);

  // `haze <project> [<file>] --line N` (e.g. from Unity), at launch or from a second launch.
  useEffect(() => {
    if (!loaded) return;
    const drain = () => void api.takeOpenRequests().then((reqs) => reqs.forEach(openRequested)).catch(console.error);
    drain();
    const un = onOpenRequest(drain);
    return () => void un.then((f) => f());
  }, [loaded]);

  // Watch open projects; keep tree, git and buffers in sync with disk.
  const openRoots = projects.filter((p) => p.open).map((p) => p.path).join("\n");
  const watched = useRef(new Set<string>());
  useEffect(() => {
    if (!loaded) return;
    const open = useWorkspace.getState().projects.filter((p) => p.open);
    const roots = new Set(open.map((p) => p.path));
    // Only what changed: re-watching every project would drop their changes meanwhile.
    for (const root of [...watched.current]) {
      if (roots.has(root)) continue;
      watched.current.delete(root);
      void api.unwatchProject(root).catch(() => {});
    }
    for (const p of open) {
      if (watched.current.has(p.path)) continue;
      watched.current.add(p.path);
      void api.watchProject(p.path).catch((e) => console.warn("watch failed", p.path, e));
      refreshGit(p.id, p.path);
      refreshRepo(p.id, p.path);
    }
  }, [loaded, openRoots]);

  // Unity projects: the live link to their Unity Editor (play mode, compilation, Console),
  // for every open project, so that one in the background still imports what agents write.
  const unityLinks = useRef(new Map<string, Promise<boolean>>());
  useEffect(() => {
    if (!loaded) return;
    const open = useWorkspace.getState().projects.filter((p) => p.open);
    for (const p of open) if (!unityLinks.current.has(p.id)) unityLinks.current.set(p.id, startUnityLink(p.id, p.path));
    for (const id of [...unityLinks.current.keys()]) {
      if (open.some((p) => p.id === id)) continue;
      unityLinks.current.delete(id);
      stopUnityLink(id);
    }
  }, [loaded, openRoots]);

  // C# support and the Unity index cost a language server's memory and a parse of every
  // script: started for the project shown, and for the others once they are opened.
  useEffect(() => {
    if (!loaded) return;
    const open = useWorkspace.getState().projects.filter((p) => p.open);
    for (const id of [...started]) {
      if (open.some((p) => p.id === id)) continue;
      started.delete(id);
      void stopCsharp(id);
    }
    if (!active || started.has(active.id)) return;
    const p = active;
    started.add(p.id);
    void loadDotnetInfo(p.id, p.path).then((info) => {
      if (info && info.projects.length) void startCsharp(p.id, p.path);
    });
    void unityLinks.current.get(p.id)?.then((linked) => linked && warmUnityIndex(p.path));
  }, [loaded, openRoots, active]);

  useEffect(() => {
    const un = onFsChange((change) => {
      const ws = useWorkspace.getState();
      const project = ws.projects.find((p) => p.path === change.root);
      if (!project) return;
      handleFsChange(project.id, change, ws.nestFiles);
      if (affectsGit(project.id, change)) refreshRepo(project.id, project.path, 400, true, change.git || change.overflow);
      void handleDiskChanges(change.overflow ? "all" : change.files);
      notifyFileChanges(change);
      editorconfigChanged([...change.files, ...change.created, ...change.removed], change.overflow || change.lost);
      unityFilesChanged(project.id, change);
      unityFilesChangedForCode(change);
      invalidateTextNav(change.root);
      if (started.has(project.id) && (change.overflow || change.files.some((f) => /\.(csproj|fsproj|sln|slnx)$|launchSettings\.json$/i.test(f)))) {
        void loadDotnetInfo(project.id, project.path).then((info) => {
          if (!info?.projects.length) return;
          csharpProjectsChanged(project.id);
          void startCsharp(project.id, project.path);
        });
      }
    });
    return () => void un.then((f) => f());
  }, []);

  const nest = useWorkspace((s) => s.nestFiles);
  useEffect(() => {
    useTree.setState({ dirs: {} });
  }, [nest]);

  useEffect(() => {
    const title = active ? `${active.name}${activeTab && !activeTab.startsWith("haze-") ? " – " + basename(activeTab) : ""} — Haze` : "Haze";
    document.title = title;
    void getCurrentWindow().setTitle(title).catch(() => {});
  }, [active, activeTab]);

  useGlobalShortcuts(active);

  if (!loaded) return <div className="app loading" />;
  return (
    <div className="app">
      <Backdrop live />
      <TitleBar project={active} />
      <div className="app-body">
        <ProjectRail />
        <div className="workspace">
          {active ? <ProjectView key={active.id} project={active} /> : <Welcome />}
        </div>
      </div>
      <StatusBar project={active} />
      {inDoc(
        popupHost.doc,
        <>
          <SearchEverywhere project={hostProject} />
          <FindInFiles project={hostProject} />
          <BranchesPopup project={hostProject} />
          <PushDialog project={hostProject} />
          <PullDialog project={hostProject} />
          <ReviewPopup project={hostProject} />
          <RebaseDialog project={hostProject} />
          <ConflictsDialog project={hostProject} />
        </>,
      )}
      <UsagesPopup active={active} />
      <CommitWindow project={commitProject} />
      <DiffWindow />
      <EditorWindows />
      <SettingsDialog />
      <ContextMenu />
      <Dialogs />
      <Toasts>
        <UpdateProgressCard />
      </Toasts>
    </div>
  );
}
