// Pure helpers the screens share: ordering, diff rows, wording. No I/O, so
// tests can call them directly.
import type { CommentView, FileView, ItemSummary, Overview, Side, State } from "./proto";

/** Answer first, then review, then the rest; the same order as the desktop board. */
const ORDER: Record<State, number> = {
  needs_input: 0,
  in_review: 1,
  changes_requested: 2,
  in_progress: 3,
  approved: 4,
  no_changes: 5,
};

export function needsYou(state: State): boolean {
  return state === "needs_input" || state === "in_review";
}

export interface Entry {
  repo: string;
  repoName: string;
  item: ItemSummary;
}

export interface Inbox {
  /** Every worktree that needs an answer or a review, across repositories. */
  needsYou: Entry[];
  /** The other worktrees, by repository. */
  repos: { id: string; name: string; error?: string | null; entries: Entry[] }[];
  /** All worktrees, for the empty state. */
  total: number;
}

function byStateThenTime(a: Entry, b: Entry): number {
  return ORDER[a.item.state] - ORDER[b.item.state] || b.item.updated - a.item.updated;
}

export function inbox(o: Overview | null): Inbox {
  const out: Inbox = { needsYou: [], repos: [], total: 0 };
  if (!o) return out;
  for (const r of o.repos) {
    const rest: Entry[] = [];
    for (const item of r.items) {
      const e = { repo: r.id, repoName: r.name, item };
      (needsYou(item.state) ? out.needsYou : rest).push(e);
      out.total += 1;
    }
    rest.sort(byStateThenTime);
    out.repos.push({ id: r.id, name: r.name, error: r.error, entries: rest });
  }
  out.needsYou.sort(byStateThenTime);
  return out;
}

export function findItem(o: Overview | null, repo: string, key: string): Entry | null {
  const r = o?.repos.find((r) => r.id === repo);
  const item = r?.items.find((i) => i.key === key);
  return r && item ? { repo: r.id, repoName: r.name, item } : null;
}

/** One row of a file's diff: a hunk's header or a line. */
export type DiffRow =
  | { id: string; kind: "hunk"; header: string }
  | { id: string; kind: "line"; k: " " | "+" | "-"; o: number | null; n: number | null; t: string };

export function diffRows(file: FileView): DiffRow[] {
  const rows: DiffRow[] = [];
  file.hunks.forEach((h, hi) => {
    rows.push({ id: `h${hi}`, kind: "hunk", header: h.header });
    h.lines.forEach((l, li) =>
      rows.push({ id: `h${hi}l${li}`, kind: "line", k: l.k, o: l.o ?? null, n: l.n ?? null, t: l.t }),
    );
  });
  return rows;
}

/** Where a comment on this line goes: removed lines count in the old file, the rest in the new. */
export function commentTarget(row: DiffRow): { side: Side; line: number } | null {
  if (row.kind !== "line") return null;
  if (row.k === "-") return row.o != null ? { side: "old", line: row.o } : null;
  return row.n != null ? { side: "new", line: row.n } : null;
}

export function commentsOn(comments: CommentView[], path: string, side: Side, line: number): CommentView[] {
  return comments.filter((c) => c.path === path && c.side === side && c.line === line);
}

/** A line's mark, spelled out for screen readers (never colour alone). */
export function lineKind(k: " " | "+" | "-"): string {
  return k === "+" ? "added" : k === "-" ? "removed" : "unchanged";
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** "just now", "5 min ago", "3 h ago", "2 d ago". `now` in Unix seconds. */
export function ago(at: number, now = Date.now() / 1000): string {
  const s = Math.max(0, Math.round(now - at));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return `${Math.floor(s / 86400)} d ago`;
}

export function shortOid(oid: string): string {
  return oid.slice(0, 7);
}

/** The relay must be an https URL; trailing slashes go. */
export function cleanRelay(url: string): string | null {
  const u = url.trim().replace(/\/+$/, "");
  return /^https:\/\/[^\s/]+(\/\S*)?$/.test(u) ? u : null;
}
