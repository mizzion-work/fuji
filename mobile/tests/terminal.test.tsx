import { expect, open, test } from "nsh/test";
import type { Request } from "../src/proto";
import { arrowKey, ctrlKey, CursorKeys } from "../src/terminal";
import { fakeLink, FakeTerminals } from "./fake";

async function inbox(fuji: FakeTerminals, sent: Request[] = []) {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink("Mee's Mac", sent, fuji) } });
  await app.waitFor("text:Pick a font");
  return app;
}

/** The app with Claude Code's terminal open. */
async function terminal(fuji: FakeTerminals) {
  const app = await inbox(fuji);
  await app.press("text:Terminals");
  await app.waitFor("text:Claude Code");
  await app.press("label:Claude Code, fuji · agent/ask, needs you");
  await app.waitUntil(() => fuji.attached.length === 1);
  return app;
}

test("a Fuji from before terminals shows no way to them", async () => {
  const fuji = new FakeTerminals();
  fuji.allowed = null;
  const sent: Request[] = [];
  const app = await inbox(fuji, sent);
  await app.waitUntil(() => sent.some((r) => r.type === "hello"));
  expect(app.shows("text:Terminals")).toBe(false);
  // It was never asked what it doesn't know.
  expect(sent.some((r) => r.type.startsWith("terminal"))).toBe(false);
});

test("while it's off on the computer, the page says where to turn it on", async () => {
  const fuji = new FakeTerminals();
  fuji.allowed = false;
  const app = await inbox(fuji);
  await app.press("text:Terminals");
  await app.waitFor("text:○ Terminal is off on this computer");
  expect(app.texts().some((t) => t.includes("Settings ▸ Mobile ▸ Terminal"))).toBe(true);
  expect(app.shows("text:Home folder")).toBe(false);
  // Turned on there: the phone can look again.
  fuji.allowed = true;
  await app.press("text:Check again");
  await app.waitFor("text:Home folder");
});

test("an open terminal shows its output and takes keys, Thai and the key row", async () => {
  const fuji = new FakeTerminals();
  const app = await terminal(fuji);
  expect(fuji.attached[0].id).toBe(7);
  expect(fuji.attached[0].cols).toBeGreaterThan(10);
  fuji.send({ kind: "screen", data: "\x1bc\x1b[32mAllow\x1b[0m cargo test? ที่นี่" });
  await app.waitUntil(() => app.texts().some((t) => t.includes("ที่นี่")));
  // Connected: no banner.
  await app.waitUntil(() => !app.shows("id:terminal-status"));

  await app.press("label:Escape");
  await app.press("label:Tab");
  await app.press("label:Up");
  await app.press("label:Control C");
  await app.press("label:|");
  expect(fuji.typed).toEqual(["\x1b", "\t", "\x1b[A", "\x03", "|"]);

  // The program asks for application cursor keys, as less and vim do.
  fuji.typed = [];
  fuji.send({ kind: "output", data: "\x1b[?1h" });
  await app.wait(50);
  await app.press("label:Up");
  // Ctrl waits for the next key, once.
  await app.press("label:Control");
  await app.press("label:Left");
  await app.press("label:Left");
  expect(fuji.typed).toEqual(["\x1bOA", "\x1b[1;5D", "\x1bOD"]);
});

test("a lost connection says so, and coming back checks it at once", async () => {
  const fuji = new FakeTerminals();
  const app = await terminal(fuji);
  fuji.send({ kind: "screen", data: "\x1bc$ make" });
  await app.waitUntil(() => app.texts().some((t) => t.includes("make")));
  await app.setLifecycle("background");
  await app.setLifecycle("active");
  expect(fuji.wakes).toBe(1);
  fuji.send({ kind: "reconnecting", message: "Lost the connection to Mee's Mac." });
  await app.waitFor("text:○ Lost the connection to Mee's Mac. Trying again…");
  // What was there stays readable, and the new screen replaces it.
  expect(app.texts().some((t) => t.includes("make"))).toBe(true);
  fuji.send({ kind: "screen", data: "\x1bc$ done" });
  await app.waitUntil(() => app.texts().some((t) => t.includes("done")));
  expect(app.texts().some((t) => t.includes("make"))).toBe(false);
  expect(app.shows("id:terminal-status")).toBe(false);
  // The same session went on: the phone attached once.
  expect(fuji.attached.length).toBe(1);

  await app.setNetworkState({ kind: "cellular", expensive: true });
  expect(fuji.wakes).toBe(2);
  // Without a network too: a frozen screen must not pass for a quiet one.
  await app.setNetworkState({ kind: "none" });
  expect(fuji.wakes).toBe(3);
  // Leaving the page lets go of it.
  await app.back();
  await app.waitUntil(() => fuji.detached === 1);
});

test("turning it off on the computer ends the session with the reason", async () => {
  const fuji = new FakeTerminals();
  const app = await terminal(fuji);
  fuji.send({ kind: "screen", data: "\x1bc$ " });
  fuji.send({ kind: "ended", message: "Terminal access is off." });
  await app.waitFor("text:■ Terminal access is off.");
  await app.press("text:Try again");
  await app.waitUntil(() => fuji.attached.length === 2);
});

test("a new shell opens in the repository, and ends only when asked", async () => {
  const fuji = new FakeTerminals();
  const sent: Request[] = [];
  const app = await inbox(fuji, sent);
  await app.press("text:Terminals");
  await app.press("label:New shell in fuji");
  await app.waitUntil(() => fuji.attached.some((a) => a.id === 9));
  const asked = sent.find((r) => r.type === "terminal_open");
  expect(asked?.type === "terminal_open" && asked.repo).toBe("r1");
  await app.back();
  await app.waitFor("label:End Shell, fuji");
  expect(sent.some((r) => r.type === "terminal_close")).toBe(false);
  app.onDialog(() => "End");
  await app.press("label:End Shell, fuji");
  await app.waitUntil(() => sent.some((r) => r.type === "terminal_close" && r.id === 9));
  await app.waitUntil(() => !app.shows("label:End Shell, fuji"));
});

test("a worktree's page opens a shell in that worktree", async () => {
  const fuji = new FakeTerminals();
  const sent: Request[] = [];
  const app = await inbox(fuji, sent);
  await app.press("label:Retheme the toolbar, In review");
  await app.press("text:Open a shell here");
  await app.waitUntil(() => fuji.attached.some((a) => a.id === 9));
  const asked = sent.find((r) => r.type === "terminal_open");
  expect(asked?.type === "terminal_open" && [asked.repo, asked.key]).toEqual(["r1", "agent/review"]);
});

test("control characters and cursor modes", () => {
  expect(ctrlKey("c")).toBe("\x03");
  expect(ctrlKey("C")).toBe("\x03");
  expect(ctrlKey(" ")).toBe("\x00");
  expect(ctrlKey("ก")).toBe(null);
  expect(arrowKey("right", true, false)).toBe("\x1bOC");
  const keys = new CursorKeys();
  // Cut anywhere, and among other modes.
  const on = "ab\x1b[?25;1h";
  for (let i = 1; i < on.length; i++) {
    keys.read("\x1b[?1l");
    expect(keys.application).toBe(false);
    keys.read(on.slice(0, i));
    keys.read(on.slice(i));
    expect(keys.application).toBe(true);
  }
  keys.read("\x1b[?2004l\x1b[?12h");
  expect(keys.application).toBe(true);
  keys.read("\x1bc");
  expect(keys.application).toBe(false);
});
