import { expect, open, test } from "nsh/test";
import { THEMES } from "../src/themes.gen";
import { fakeLink } from "./fake";

test("the phone offers the desktop's themes, Fuji's own first", () => {
  const names = THEMES.map((t) => t.name);
  expect(names.slice(0, 2)).toEqual(["Fuji Dark", "Fuji Light"]);
  for (const n of ["Nord", "Dracula", "Gruvbox Dark", "Gruvbox Light", "Solarized Light", "Tokyo Night"]) {
    expect(names).toContain(n);
  }
  expect(THEMES.length).toBe(14);
  // Every theme fills the tokens the screens use.
  for (const t of THEMES) {
    for (const k of ["background", "foreground", "card", "primary", "primary-foreground", "muted", "muted-foreground", "border"]) {
      expect(typeof t.vars[k]).toBe("string");
    }
    // Hex only: NSH's setTheme refuses GPUI's named colours ("red-500").
    for (const v of Object.values(t.vars)) expect(/^#[0-9a-f]{6}([0-9a-f]{2})?$/.test(v)).toBe(true);
  }
});

test("Settings picks a theme and says which with a check mark", async () => {
  const app = await open("../App.tsx", { modules: { "fuji-link": fakeLink("Mee's Mac") } });
  await app.waitFor("text:Pick a font");
  await app.press("text:Settings");
  await app.waitFor("text:Nord");
  const before = app.texts();
  expect(before).toContain("Fuji Light");
  expect(before).toContain("Fuji Dark");
  await app.press("label:Nord");
  await app.press("label:Dark");
  await app.waitUntil(() => {
    const t = app.texts();
    const i = t.indexOf("Nord");
    return i > 0 && t[i - 1] === "✓";
  });
  const t = app.texts();
  // Fuji Dark is no longer the chosen dark theme.
  expect(t[t.indexOf("Fuji Dark") - 1]).not.toBe("✓");
});
