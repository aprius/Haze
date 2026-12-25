import { describe, expect, it } from "vitest";
import { findPathCandidates, findUrls, parseOscCwd, urlLinks } from "./termLinks";

describe("findPathCandidates", () => {
  it("parses msbuild diagnostics", () => {
    const [m] = findPathCandidates("/repo/src/Program.cs(12,5): error CS1002: ; expected");
    expect(m).toMatchObject({ path: "/repo/src/Program.cs", line: 12, column: 5, index: 0 });
  });

  it("parses windows paths", () => {
    const [m] = findPathCandidates("C:\\work\\App\\Startup.cs(3,1): warning CS0168");
    expect(m).toMatchObject({ path: "C:\\work\\App\\Startup.cs", line: 3, column: 1 });
  });

  it("parses colon line numbers and relative paths", () => {
    const ms = findPathCandidates("  at src/app.ts:42:7 and ./README.md");
    expect(ms.map((m) => [m.path, m.line, m.column])).toEqual([
      ["src/app.ts", 42, 7],
      ["./README.md", undefined, undefined],
    ]);
  });

  it("ignores urls", () => {
    expect(findPathCandidates("see https://example.com/docs/index.html")).toEqual([]);
  });
});

describe("findUrls", () => {
  const urls = (text: string) => findUrls(text).map((m) => m.url);

  it("finds urls with ports, queries and fragments", () => {
    expect(findUrls("  Local: http://localhost:5173/")).toEqual([{ index: 9, url: "http://localhost:5173/" }]);
    expect(urls("https://a.dev/x?q=1%262&b=c#top and http://b.dev")).toEqual(["https://a.dev/x?q=1%262&b=c#top", "http://b.dev"]);
  });

  it("leaves out the text around", () => {
    expect(urls("See https://a.dev/x. Or (https://b.dev/y), [c](https://c.dev/z).")).toEqual(["https://a.dev/x", "https://b.dev/y", "https://c.dev/z"]);
    expect(urls('"https://a.dev/x" <https://b.dev> │https://c.dev│')).toEqual(["https://a.dev/x", "https://b.dev", "https://c.dev"]);
    expect(urls("nothing at https:// or ftp://a.dev")).toEqual([]);
  });

  it("keeps brackets that belong to the url", () => {
    expect(urls("(https://en.wikipedia.org/wiki/C_(language))")).toEqual(["https://en.wikipedia.org/wiki/C_(language)"]);
  });
});

describe("urlLinks", () => {
  /** Rows of `cols` cells; a row starting with "+" continues the one above, "漢" takes two cells. */
  const buffer = (cols: number, rows: string[]) => ({
    getLine(y: number) {
      if (rows[y] === undefined) return undefined;
      const isWrapped = rows[y].startsWith("+");
      const cells = [...rows[y].slice(isWrapped ? 1 : 0)].flatMap((c) => (c === "漢" ? [[c, 2], ["", 0]] : [[c, 1]])) as [string, number][];
      return {
        isWrapped,
        length: cols,
        getCell: (x: number) => ({ getChars: () => cells[x]?.[0] ?? "", getWidth: () => cells[x]?.[1] ?? 1 }),
      };
    },
  });

  it("joins a url wrapped over rows, from any of them", () => {
    const b = buffer(12, ["x", "go https://a", "+.dev/long/pa", "+th ok", "https://b.c"]);
    const link = { url: "https://a.dev/long/path", range: { start: { x: 4, y: 2 }, end: { x: 2, y: 4 } } };
    for (const y of [2, 3, 4]) expect(urlLinks(b, y)).toEqual([link]);
    expect(urlLinks(b, 1)).toEqual([]);
    expect(urlLinks(b, 5)).toEqual([{ url: "https://b.c", range: { start: { x: 1, y: 5 }, end: { x: 11, y: 5 } } }]);
  });

  it("counts cells, not characters", () => {
    expect(urlLinks(buffer(20, ["漢 https://a.b"]), 1)).toEqual([{ url: "https://a.b", range: { start: { x: 4, y: 1 }, end: { x: 14, y: 1 } } }]);
  });
});

describe("parseOscCwd", () => {
  it("reads OSC 7 file URLs", () => {
    expect(parseOscCwd(7, "file://my-host/home/me/My%20App")).toBe("/home/me/My App");
    expect(parseOscCwd(7, "file:///C:/work/App")).toBe("C:/work/App");
    expect(parseOscCwd(7, "not a url")).toBeNull();
  });

  it("reads OSC 9;9 and ignores other OSC 9 messages", () => {
    expect(parseOscCwd(9, '9;"C:\\work\\App"')).toBe("C:\\work\\App");
    expect(parseOscCwd(9, "build finished")).toBeNull();
  });
});
