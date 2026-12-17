import { describe, expect, it } from "vitest";
import type { DotnetProject } from "../ipc";
import { projectChanges, solutionProjects } from "./projects";

const project = (path: string, inSolution: boolean): DotnetProject => ({ path, name: path, inSolution, isTest: false, runnable: false, launchProfiles: [] });

describe("projects Roslyn loads", () => {
  it("takes the solution's, not the ones beside it", () => {
    const projects = [project("/u/Wingman.csproj", true), project("/u/Assets/Wingman.gen.csproj", false)];
    expect(solutionProjects({ solutions: ["/u/u.sln"], projects })).toEqual(["/u/Wingman.csproj"]);
  });

  it("takes every project without a solution", () => {
    expect(solutionProjects({ solutions: [], projects: [project("/a/A.csproj", false)] })).toEqual(["/a/A.csproj"]);
    expect(solutionProjects(undefined)).toEqual([]);
  });

  it("tells an added project from a renamed one", () => {
    const loaded = new Set(["/u/Wingman.csproj", "/u/Game.csproj"]);
    expect(projectChanges(loaded, ["/u/Game.csproj", "/u/Wingman.csproj", "/u/New.csproj"])).toEqual({ added: ["/u/New.csproj"], removed: [] });
    expect(projectChanges(loaded, ["/u/Game.csproj", "/u/WorldEditor.Wingman.csproj"])).toEqual({ added: ["/u/WorldEditor.Wingman.csproj"], removed: ["/u/Wingman.csproj"] });
  });
});
