// What Fuji and the phone say to each other: the JSON shapes of
// crates/remote/src/proto.rs (serde, tagged by "type" / "kind").
// Keep this in step with that file; Fuji is the source of truth.

/** A board state. Fuji sends its glyph and label with it: show both, never colour alone. */
export type State = "needs_input" | "in_review" | "approved" | "changes_requested" | "in_progress" | "no_changes";
export type Verdict = "approved" | "changes_requested";
export type Side = "old" | "new";
export type Author = "you" | "agent";

export interface PushTarget {
  relay: string;
  handle: string;
}

export type Request =
  | { type: "hello"; protocol: number; device: string; app_version: string }
  | { type: "overview" }
  | { type: "item"; repo: string; key: string }
  | { type: "diff"; repo: string; key: string; path?: string | null }
  | { type: "answer"; repo: string; key: string; body: string }
  | { type: "comment"; repo: string; key: string; path: string; side: Side; line: number; body: string; head: string }
  | { type: "reply"; repo: string; key: string; id: number; body: string }
  | { type: "resolve"; repo: string; key: string; id: number; resolved: boolean }
  | { type: "review"; repo: string; key: string; verdict: Verdict | null; head: string }
  | { type: "mark_read"; repo: string; key: string }
  | { type: "set_push"; target: PushTarget | null }
  | { type: "terminals" }
  | { type: "terminal_open"; repo: string | null; key: string | null; token: string; cols: number; rows: number }
  | { type: "terminal_close"; id: number };

export type Response =
  | { type: "ok" }
  | { type: "error"; message: string }
  | ({ type: "hello" } & Hello)
  | ({ type: "overview" } & Overview)
  | ({ type: "item" } & ItemDetail)
  | ({ type: "diff" } & DiffView)
  | ({ type: "event" } & Event)
  | { type: "created"; id: number }
  | ({ type: "terminals" } & TerminalsView);

/** Hello's `features`: this Fuji knows the terminal requests. */
export const FEATURE_TERMINAL = "terminal";

export interface TerminalsView {
  /** Settings ▸ Mobile ▸ Terminal on the computer; while off, it refuses everything else. */
  allowed: boolean;
  terminals: TerminalInfo[];
}

export interface TerminalInfo {
  id: number;
  name: string;
  place: string;
  glyph: string;
  label: string;
  agent: boolean;
  /** Opened from a phone, else one of Fuji's own tabs. */
  phone: boolean;
}

export interface Hello {
  protocol: number;
  computer: string;
  fuji_version: string;
  /** What this Fuji offers beyond protocol 1, e.g. "agent_events". */
  features?: string[];
}

export type Event =
  | { kind: "changed"; repo: string }
  | { kind: "attention"; repo: string; key: string; state: State; title: string }
  | {
      /** An agent in a Fuji terminal or the agent chat asks for something or finished. */
      kind: "agent";
      /** The repository's id ("" when Fuji doesn't share it). */
      repo: string;
      /** The worktree's board key (branch), if any. */
      key?: string | null;
      agent: string;
      /** Repository and branch, for people. */
      place: string;
      needs_you: boolean;
      text?: string | null;
    }
  | { kind: "unknown" };

export interface Overview {
  computer: string;
  repos: RepoSummary[];
  at: number;
}

export interface RepoSummary {
  id: string;
  name: string;
  base: string;
  items: ItemSummary[];
  error?: string | null;
}

export interface ItemSummary {
  key: string;
  title: string;
  state: State;
  glyph: string;
  label: string;
  question?: string | null;
  summary: string;
  agent: string;
  assignee?: string | null;
  priority: string;
  labels: string[];
  head: string;
  ahead: number;
  behind: number;
  files: number;
  insertions: number;
  deletions: number;
  open_comments: number;
  conflicts: number;
  dirty: number;
  unread: boolean;
  updated: number;
}

export interface ItemDetail {
  repo: string;
  base: string;
  item: ItemSummary;
  report?: Report | null;
  answers: AnswerView[];
  review?: ReviewView | null;
  comments: CommentView[];
  commits: CommitView[];
  activity: ActivityView[];
}

export interface Report {
  state: string;
  title: string;
  summary: string;
  agent: string;
  at: number;
}

export interface AnswerView {
  body: string;
  at: number;
  via?: string | null;
}

export interface ReviewView {
  verdict: Verdict;
  head: string;
  current: boolean;
  at: number;
}

export interface CommentView {
  id: number;
  path: string;
  side: Side;
  line: number;
  body: string;
  code: string;
  author: Author;
  at: number;
  resolved: boolean;
  outdated: boolean;
  replies: ReplyView[];
}

export interface ReplyView {
  author: Author;
  body: string;
  at: number;
}

export interface CommitView {
  oid: string;
  subject: string;
  author: string;
  time: number;
}

export interface ActivityView {
  at: number;
  author: Author;
  text: string;
}

export interface DiffView {
  base: string;
  merge_base: string;
  head: string;
  files: FileView[];
  truncated: boolean;
}

export interface FileView {
  path: string;
  old_path?: string | null;
  change: string;
  binary: boolean;
  additions: number;
  deletions: number;
  hunks: HunkView[];
  omitted: boolean;
}

export interface HunkView {
  header: string;
  lines: LineView[];
}

/** One diff line: `k` is " " context, "+" added, "-" removed; `o`/`n` old/new line numbers. */
export interface LineView {
  k: " " | "+" | "-";
  o?: number | null;
  n?: number | null;
  t: string;
}
