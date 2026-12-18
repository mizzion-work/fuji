import { expect, open, test } from "nsh/test";
import { fakeLink } from "./fake";

test("an unpaired phone shows the pairing screen with a paste box", async () => {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink(null) } });
  expect(app.texts()).toContain("Pair this phone with Fuji on your computer.");
  expect(app.texts()).toContain("Scan the QR code");
  expect(app.shows("id:pair-code")).toBe(true);
  // Nothing to pair with yet.
  expect(app.enabled("text:Pair")).toBe(false);
});

test("pasting a code pairs and opens the inbox", async () => {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink(null) } });
  await app.type("id:pair-code", "FUJI1abcdef");
  await app.press("text:Pair");
  await app.waitFor("text:Pick a font");
  expect(app.shows("id:pair-code")).toBe(false);
});

test("a code that isn't Fuji's says so and stays on the pairing screen", async () => {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink(null) } });
  await app.type("id:pair-code", "hello");
  await app.press("text:Pair");
  await app.waitUntil(() => app.texts().some((t) => t.includes("isn't a Fuji pairing code")));
  expect(app.shows("id:pair-code")).toBe(true);
});
