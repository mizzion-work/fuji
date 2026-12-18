import { expect, open, test } from "nsh/test";
import type { Request } from "../src/proto";
import { fakeLink } from "./fake";

test("the inbox puts what needs you first, as glyph and word", async () => {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink("Mee's Mac") } });
  await app.waitFor("text:Pick a font");
  const texts = app.texts();
  // State is never colour alone: each badge reads its glyph and its label.
  expect(texts).toContain("? Needs input");
  expect(texts).toContain("◎ In review");
  expect(texts).toContain("◐ In progress");
  expect(texts).toContain("New");
  // Needs you (an answer, then a review) comes before the repository's own list.
  // Section titles show in capitals.
  const needs = texts.indexOf("NEEDS YOU · 2");
  const repo = texts.indexOf("FUJI");
  expect(needs).toBeGreaterThan(-1);
  expect(needs).toBeLessThan(texts.indexOf("Pick a font"));
  expect(texts.indexOf("Pick a font")).toBeLessThan(texts.indexOf("Retheme the toolbar"));
  expect(texts.indexOf("Retheme the toolbar")).toBeLessThan(repo);
  expect(repo).toBeLessThan(texts.indexOf("Add the cycle bar"));
});

test("answering a question sends it to Fuji", async () => {
  const sent: Request[] = [];
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink("Mee's Mac", sent) } });
  await app.waitFor("text:Pick a font");
  await app.press("label:Pick a font, Needs input, unread");
  await app.waitFor("id:answer");
  expect(app.texts()).toContain("Inter or SF Pro?");
  await app.type("id:answer", "Inter");
  await app.press("text:Send answer");
  await app.waitUntil(() => sent.some((r) => r.type === "answer"));
  expect(sent.find((r) => r.type === "answer")).toEqual({
    type: "answer",
    repo: "r1",
    key: "agent/ask",
    body: "Inter",
  });
  // Opening it marked it read.
  expect(sent.some((r) => r.type === "mark_read" && r.key === "agent/ask")).toBe(true);
});

test("approving sends the head the phone showed; there is no merge button", async () => {
  const sent: Request[] = [];
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink("Mee's Mac", sent) } });
  await app.waitFor("text:Pick a font");
  await app.press("label:Retheme the toolbar, In review");
  await app.waitFor("text:✓ Approve");
  expect(app.texts().some((t) => /merge|land/i.test(t) && !t.includes("stay on the computer"))).toBe(false);
  await app.press("text:✓ Approve");
  await app.waitUntil(() => sent.some((r) => r.type === "review"));
  expect(sent.find((r) => r.type === "review")).toEqual({
    type: "review",
    repo: "r1",
    key: "agent/review",
    verdict: "approved",
    head: "1111111111111111111111111111111111111111",
  });
});
