// The app's one way to Fuji: the `fuji-link` Rust module (ext/fuji-link),
// with the protocol's JSON parsed and typed. Tests replace `fuji-link`'s
// exports with `open(..., { modules: { "fuji-link": { ... } } })`, so the
// screens run on fake data without a Mac.
import { FujiLink } from "fuji-link";
import type {
  DiffView,
  Event,
  Hello,
  ItemDetail,
  Overview,
  PushTarget,
  Request,
  Response,
  Side,
  TerminalsView,
  Verdict,
} from "./proto";

/** The paired computer's name, or null when the phone isn't paired. */
export function pairedComputer(): string | null {
  return FujiLink.status() ?? null;
}

/** Pairs with the computer showing `code`; resolves with its name. */
export function pair(code: string, device: string): Promise<string> {
  return FujiLink.pair(code, device);
}

/** Forgets the computer; resolves with whether Fuji heard it. */
export function forget(): Promise<boolean> {
  return FujiLink.forget();
}

/** The pairing code in the photo at `path`. */
export function decodeQr(path: string): Promise<string> {
  return FujiLink.decodeQr(path);
}

/** The next event, or null when none came within the wait (about 25 s). */
export async function nextEvent(): Promise<Event | null> {
  const json = await FujiLink.nextEvent();
  return json === "null" ? null : (JSON.parse(json) as Event);
}

async function send(req: Request): Promise<Response> {
  const resp = JSON.parse(await FujiLink.request(JSON.stringify(req))) as Response;
  if (resp.type === "error") throw new Error(resp.message);
  return resp;
}

async function expect<T extends Response["type"]>(req: Request, type: T): Promise<Extract<Response, { type: T }>> {
  const resp = await send(req);
  if (resp.type !== type) throw new Error(`Fuji answered "${resp.type}" where "${type}" was expected.`);
  return resp as Extract<Response, { type: T }>;
}

export const fuji = {
  /** What this Fuji is and offers (older ones lack features). */
  hello: (): Promise<Hello> => expect({ type: "hello", protocol: 1, device: "", app_version: "" }, "hello"),
  overview: (): Promise<Overview> => expect({ type: "overview" }, "overview"),
  item: (repo: string, key: string): Promise<ItemDetail> => expect({ type: "item", repo, key }, "item"),
  diff: (repo: string, key: string, path?: string): Promise<DiffView> =>
    expect({ type: "diff", repo, key, path: path ?? null }, "diff"),
  answer: (repo: string, key: string, body: string) => expect({ type: "answer", repo, key, body }, "ok"),
  comment: (repo: string, key: string, path: string, side: Side, line: number, body: string, head: string) =>
    expect({ type: "comment", repo, key, path, side, line, body, head }, "created"),
  reply: (repo: string, key: string, id: number, body: string) => expect({ type: "reply", repo, key, id, body }, "ok"),
  resolve: (repo: string, key: string, id: number, resolved: boolean) =>
    expect({ type: "resolve", repo, key, id, resolved }, "ok"),
  /** Approves or requests changes for `head`, the commit the phone showed; null clears it. */
  review: (repo: string, key: string, verdict: Verdict | null, head: string) =>
    expect({ type: "review", repo, key, verdict, head }, "ok"),
  markRead: (repo: string, key: string) => expect({ type: "mark_read", repo, key }, "ok"),
  terminals: (): Promise<TerminalsView> => expect({ type: "terminals" }, "terminals"),
  /** Opens a shell in a worktree, a repository's main folder or the home folder. */
  openTerminal: (repo?: string, key?: string) =>
    expect(
      {
        type: "terminal_open",
        repo: repo ?? null,
        key: key ?? null,
        // The link may send a request twice: one token, one shell.
        token: `${Date.now()}-${Math.random()}`,
        cols: 80,
        rows: 24,
      },
      "created",
    ),
  closeTerminal: (id: number) => expect({ type: "terminal_close", id }, "ok"),
  setPush: (target: PushTarget | null) => expect({ type: "set_push", target }, "ok"),
};

/** An error's message, for the screen. */
export function messageOf(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}
