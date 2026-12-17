// Which projects Roslyn has loaded. It loads a solution once, at startup: a
// project added to it later (a new .asmdef in Unity) is never loaded, and its
// scripts are loose files, without Unity's references. One removed (a renamed
// .asmdef) is never unloaded, and its scripts belong to both assemblies. Haze
// follows the solution instead (see CsharpSession.followSolution).
import type { DotnetInfo } from "../ipc";

/** The projects Roslyn loads by itself: the solution's, else every one found (not those beside a solution, like another tool's). */
export function solutionProjects(info: Pick<DotnetInfo, "solutions" | "projects"> | undefined): string[] {
  if (!info) return [];
  return (info.solutions.length ? info.projects.filter((p) => p.inSolution) : info.projects).map((p) => p.path);
}

/** What changed since the projects `loaded`. */
export function projectChanges(loaded: ReadonlySet<string>, now: string[]): { added: string[]; removed: string[] } {
  const current = new Set(now);
  return { added: now.filter((p) => !loaded.has(p)), removed: [...loaded].filter((p) => !current.has(p)) };
}
