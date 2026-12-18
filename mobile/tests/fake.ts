// Fake Fuji for the screen tests: an overview, an item, and a `fuji-link`
// stand-in that answers requests from them and records what the app sent.
import type { ItemDetail, ItemSummary, Overview, Request } from "../src/proto";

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

/** A `fuji-link` stand-in, paired with `computer` (null: not paired). `sent` gets every request. */
export function fakeLink(computer: string | null, sent: Request[] = []) {
  return {
    "FujiLink.status": computer,
    "FujiLink.pair": async (code: string) => {
      if (!code.startsWith("FUJI1")) throw new Error("That isn't a Fuji pairing code.");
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
          return JSON.stringify({ type: "ok" });
      }
    },
    // Nothing to say: the stream waits for good.
    "FujiLink.nextEvent": () => new Promise<string>(() => {}),
    "FujiLink.forget": async () => true,
  };
}
