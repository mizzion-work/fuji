// Fake Fuji for the screen tests: an overview, an item, and a `fuji-link`
// stand-in that answers requests from them and records what the app sent.
import type { ItemDetail, ItemSummary, Overview, Request, TerminalInfo } from "../src/proto";
import type { Update } from "../src/terminal";

const now = Math.floor(Date.now() / 1000);

export function item(over: Partial<ItemSummary>): ItemSummary {
  return {
    key: "agent/x",
    title: "",
    state: "in_progress",
    glyph: "◐",
    label: "In progress",
    question: null,
    summary: "",
    agent: "claude",
    assignee: null,
    priority: "none",
    labels: [],
    head: "1111111111111111111111111111111111111111",
    ahead: 1,
    behind: 0,
    files: 2,
    insertions: 10,
    deletions: 3,
    open_comments: 0,
    conflicts: 0,
    dirty: 0,
    unread: false,
    updated: now - 600,
    ...over,
  };
}

export const overview: Overview = {
  computer: "Mee's Mac",
  at: now,
  repos: [
    {
      id: "r1",
      name: "fuji",
      base: "main",
      items: [
        item({ key: "agent/working", title: "Add the cycle bar", updated: now - 60 }),
        item({
          key: "agent/review",
          title: "Retheme the toolbar",
          state: "in_review",
          glyph: "◎",
          label: "In review",
          updated: now - 300,
        }),
        item({
          key: "agent/ask",
          title: "Pick a font",
          state: "needs_input",
          glyph: "?",
          label: "Needs input",
          question: "Inter or SF Pro?",
          unread: true,
          updated: now - 1200,
        }),
      ],
    },
  ],
};

export function detail(key: string): ItemDetail {
  const summary = overview.repos[0].items.find((i) => i.key === key) ?? item({ key });
  return {
    repo: "r1",
    base: "main",
    item: summary,
    report: null,
    answers: [],
    review: null,
    comments: [],
    commits: [{ oid: summary.head, subject: "Do the work", author: "claude", time: now - 900 }],
    activity: [],
  };
}

/** The computer's terminals: whether it allows them, and what the phone does with one. */
export class FakeTerminals {
  /** null: a Fuji from before terminals. */
  allowed: boolean | null = true;
  list: TerminalInfo[] = [
    { id: 7, name: "Claude Code", place: "fuji · agent/ask", glyph: "?", label: "needs you", agent: true, phone: false },
  ];
  attached: { id: number; cols: number; rows: number }[] = [];
  typed: string[] = [];
  sizes: { cols: number; rows: number }[] = [];
  wakes = 0;
  detached = 0;
  connected = true;
  private queue: Update[][] = [];

  /** What Fuji sends next. */
  send(...updates: Update[]) {
    this.queue.push(updates);
  }

  answer(req: Request): object {
    if (req.type === "hello") {
      const features = this.allowed === null ? ["agent_events"] : ["agent_events", "terminal"];
      return { type: "hello", protocol: 1, computer: "Mee's Mac", fuji_version: "2.4.0", features };
    }
    if (req.type === "terminals") {
      return { type: "terminals", allowed: this.allowed === true, terminals: this.allowed ? this.list : [] };
    }
    if (req.type === "terminal_open") {
      this.list.push({ id: 9, name: "Shell", place: "fuji", glyph: "◦", label: "open", agent: false, phone: true });
      return { type: "created", id: 9 };
    }
    if (req.type === "terminal_close") this.list = this.list.filter((t) => t.id !== req.id);
    return { type: "ok" };
  }

  readonly link = {
    "FujiLink.terminalAttach": async (id: number, cols: number, rows: number) => this.attached.push({ id, cols, rows }),
    // The real one waits; here that would hold up the test's own steps.
    "FujiLink.terminalNext": async () => JSON.stringify(this.queue.shift() ?? []),
    "FujiLink.terminalInput": (_: number, data: string) => {
      if (this.connected) this.typed.push(data);
      return this.connected;
    },
    "FujiLink.terminalResize": (_: number, cols: number, rows: number) => void this.sizes.push({ cols, rows }),
    "FujiLink.terminalWake": () => void this.wakes++,
    "FujiLink.terminalDetach": () => void this.detached++,
  };
}

/** A `fuji-link` stand-in, paired with `computer` (null: not paired). `sent` gets every request. */
export function fakeLink(computer: string | null, sent: Request[] = [], terminals = new FakeTerminals()) {
  return {
    "FujiLink.status": computer,
    "FujiLink.pair": async (code: string) => {
      if (!/^FUJI[12]/.test(code)) throw new Error("That isn't a Fuji pairing code.");
      return "Mee's Mac";
    },
    "FujiLink.request": async (json: string) => {
      const req = JSON.parse(json) as Request;
      sent.push(req);
      switch (req.type) {
        case "overview":
          return JSON.stringify({ type: "overview", ...overview });
        case "item":
          return JSON.stringify({ type: "item", ...detail(req.key) });
        default:
          return JSON.stringify(terminals.answer(req));
      }
    },
    // Nothing to say: the stream waits for good.
    "FujiLink.nextEvent": () => new Promise<string>(() => {}),
    "FujiLink.forget": async () => true,
    ...terminals.link,
  };
}
