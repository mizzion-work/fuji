// A terminal's connection, as the terminal screen uses it, and the bytes its
// key row sends. The screen (TerminalScreen.tsx) knows only TerminalLink:
// Fuji's terminals are one kind, another (SSH) would be a second.
import { FujiLink } from "fuji-link";

export interface Size {
  cols: number;
  rows: number;
}

/** What a connection tells the screen (ext/fuji-link/src/terminal.rs). */
export type Update =
  /** Clear and show this: the terminal as it is now. */
  | { kind: "screen"; data: string }
  | { kind: "output"; data: string }
  /** The program ended. */
  | { kind: "exited"; label: string }
  /** No connection; it is tried again by itself. */
  | { kind: "reconnecting"; message: string }
  /** Over for good. Last. */
  | { kind: "ended"; message: string };

export interface TerminalLink {
  /** Waits for what's new, oldest first. Empty: nothing yet, ask again (never after `ended`). */
  next(): Promise<Update[]>;
  /** Types `data`; false when there is no connection (nothing is kept for later). */
  input(data: string): boolean;
  resize(size: Size): void;
  /** The app is in front again, or the network changed: check the connection now. */
  wake(): void;
  /** Stops showing it. What runs in it goes on. */
  detach(): void;
}

export type Connect = (size: Size) => Promise<TerminalLink>;

/** Terminal `id` of the paired computer, over its iroh link. */
export function fujiTerminal(id: number): Connect {
  return async (size) => {
    const handle = await FujiLink.terminalAttach(id, size.cols, size.rows);
    return {
      next: async () => JSON.parse(await FujiLink.terminalNext(handle)) as Update[],
      input: (data) => FujiLink.terminalInput(handle, data),
      resize: (s) => FujiLink.terminalResize(handle, s.cols, s.rows),
      wake: () => FujiLink.terminalWake(handle),
      detach: () => FujiLink.terminalDetach(handle),
    };
  };
}

export type Arrow = "up" | "down" | "right" | "left";

const ARROWS: Record<Arrow, string> = { up: "A", down: "B", right: "C", left: "D" };

/**
 * An arrow key. Programs that asked for "application cursor keys" (less,
 * vim) read another sequence than a shell does; with Ctrl there is one.
 */
export function arrowKey(arrow: Arrow, application: boolean, ctrl: boolean): string {
  if (ctrl) return `\x1b[1;5${ARROWS[arrow]}`;
  return (application ? "\x1bO" : "\x1b[") + ARROWS[arrow];
}

/** The control character of `key` (Ctrl+C is "\x03"); null when it has none. */
export function ctrlKey(key: string): string | null {
  if (/^[a-z]$/i.test(key)) return String.fromCharCode(key.toUpperCase().charCodeAt(0) - 64);
  const others: Record<string, string> = {
    " ": "\x00",
    "@": "\x00",
    "[": "\x1b",
    "\\": "\x1c",
    "]": "\x1d",
    "^": "\x1e",
    _: "\x1f",
    "/": "\x1f",
    "?": "\x7f",
  };
  return others[key] ?? null;
}

/** Follows a program's output for whether it asked for application cursor keys. */
export class CursorKeys {
  application = false;
  private tail = "";

  read(output: string) {
    const text = this.tail + output;
    // ESC c resets; ESC [ ? … h / l sets and clears modes, 1 among them.
    const modes = /\x1bc|\x1b\[\?([0-9;]*)([hl])/g;
    let end = 0;
    for (let m = modes.exec(text); m; m = modes.exec(text)) {
      end = modes.lastIndex;
      if (m[0] === "\x1bc") this.application = false;
      else if (m[1].split(";").includes("1")) this.application = m[2] === "h";
    }
    // A sequence cut in two is read with the next output.
    const rest = text.slice(end);
    const cut = rest.lastIndexOf("\x1b");
    this.tail = cut >= 0 && rest.length - cut < 32 ? rest.slice(cut) : "";
  }
}

// The same colours as Fuji's terminal (crates/app/src/terminal/cells.rs):
// red and green lean to vermillion and bluish green, so they stay apart for
// red-green colour blindness.
const ANSI_DARK = [
  "#3b3b3b", "#ff7a45", "#2fb5a0", "#e8cc4a", "#5aa9ff", "#d27ad8", "#4fc8e0", "#d4d4d4",
  "#6e6e6e", "#ffa070", "#6fe0c8", "#fff07a", "#8cc4ff", "#eaa0ee", "#8ee4f4", "#ffffff",
];
const ANSI_LIGHT = [
  "#1a1a1a", "#c84b00", "#007a66", "#8a6a00", "#1f5fd1", "#a8329e", "#00789a", "#8c8c8c",
  "#5e5e5e", "#e0661a", "#009c84", "#a88400", "#4a80e8", "#c050b8", "#0096b8", "#3c3c3c",
];

export const ansiColors = (scheme: "light" | "dark") => (scheme === "dark" ? ANSI_DARK : ANSI_LIGHT);
