// Finds file references in terminal output, e.g.
//   src/Program.cs(12,5): error CS1002     (MSBuild / dotnet)
//   src/app.ts:42:7                         (most tools)
//   ./README.md

export interface PathMatch {
  /** Offset of the match in the line (string index). */
  index: number;
  /** Full matched text, including any line/column suffix. */
  text: string;
  path: string;
  line?: number;
  column?: number;
}

const PATH_RE =
  /((?:[A-Za-z]:[\\/]|~\/|\.{1,2}[\\/]|\/)?(?:[\w.@+-]+[\\/])*[\w@+-][\w.@+-]*\.[A-Za-z][A-Za-z0-9]{0,9})(?:\((\d+)(?:,(\d+))?\)|:(\d+)(?::(\d+))?)?/g;

export function findPathCandidates(line: string): PathMatch[] {
  const out: PathMatch[] = [];
  for (const m of line.matchAll(PATH_RE)) {
    const index = m.index ?? 0;
    // Skip anything inside a URL (`https://host/x.html`).
    const tokenStart = line.lastIndexOf(" ", index) + 1;
    if (/^[a-z][\w+.-]*:\/\//i.test(line.slice(tokenStart))) continue;
    const lineNo = m[2] ?? m[4];
    const colNo = m[3] ?? m[5];
    out.push({
      index,
      text: m[0],
      path: m[1],
      line: lineNo ? Number(lineNo) : undefined,
      column: colNo ? Number(colNo) : undefined,
    });
  }
  return out;
}

export interface UrlMatch {
  /** Offset of the match in the text (string index). */
  index: number;
  url: string;
}

// Quotes, angle brackets and the lines agents draw boxes with end a URL.
const URL_RE = /\bhttps?:\/\/[^\s<>"'`{}|\\^\u2500-\u259f]+/gi;
const PAIRS: Record<string, string> = { ")": "(", "]": "[" };

/** The http(s) URLs in `text`, without the punctuation of the sentence around them. */
export function findUrls(text: string): UrlMatch[] {
  const out: UrlMatch[] = [];
  for (const m of text.matchAll(URL_RE)) {
    let url = m[0];
    for (;;) {
      const last = url[url.length - 1];
      const open = PAIRS[last];
      // A closing bracket belongs to the URL when it closes one opened in it.
      if (open ? url.split(last).length > url.split(open).length : /[.,;:!?*]/.test(last)) url = url.slice(0, -1);
      else break;
    }
    if (/^https?:\/\/./i.test(url)) out.push({ index: m.index, url });
  }
  return out;
}

/** The parts of xterm's buffer `urlLinks` reads. */
interface Lines {
  getLine(y: number): { isWrapped: boolean; length: number; getCell(x: number): { getChars(): string; getWidth(): number } | undefined } | undefined;
}

export interface UrlLink {
  url: string;
  /** 1-based, `end` inclusive, as xterm's link ranges. */
  range: { start: { x: number; y: number }; end: { x: number; y: number } };
}

/** Rows read on each side of the hovered one: enough for any URL, and a huge wrapped line stays cheap. */
const MAX_WRAPPED = 30;

/** The URLs touching buffer row `y` (1-based), including ones wrapped over several rows. */
export function urlLinks(buffer: Lines, y: number): UrlLink[] {
  const row = y - 1;
  let first = row;
  while (first > 0 && row - first < MAX_WRAPPED && buffer.getLine(first)?.isWrapped) first--;
  let text = "";
  // The cell of each character of `text`: wide and combined ones make the two differ.
  const cells: { x: number; y: number }[] = [];
  for (let r = first; r <= row + MAX_WRAPPED; r++) {
    const line = buffer.getLine(r);
    if (!line || (r > first && !line.isWrapped)) break;
    for (let x = 0; x < line.length; x++) {
      const cell = line.getCell(x);
      if (!cell || cell.getWidth() === 0) continue;
      const chars = cell.getChars() || " ";
      text += chars;
      for (let i = 0; i < chars.length; i++) cells.push({ x: x + 1, y: r + 1 });
    }
  }
  return findUrls(text)
    .map(({ index, url }) => ({ url, range: { start: cells[index], end: cells[index + url.length - 1] } }))
    .filter(({ range }) => range.start.y <= y && range.end.y >= y);
}

/**
 * Directory a shell reports as it changes: OSC 7 (`file://host/path`, fish,
 * Starship, macOS zsh…) or OSC 9;9 (`9;C:\path`, Windows Terminal style).
 */
export function parseOscCwd(code: 7 | 9, data: string): string | null {
  if (code === 9) {
    if (!data.startsWith("9;")) return null;
    return data.slice(2).replace(/^"(.*)"$/, "$1") || null;
  }
  try {
    const url = new URL(data);
    if (url.protocol !== "file:") return null;
    const path = decodeURIComponent(url.pathname);
    // file:///C:/Users/me → C:/Users/me
    return /^\/[A-Za-z]:/.test(path) ? path.slice(1) : path || null;
  } catch {
    return null;
  }
}
