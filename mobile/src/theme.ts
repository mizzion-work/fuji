// The look: the same themes as Fuji on the computer (themes.gen.ts), a light
// and a dark one, and whether to follow the system. Kept on the phone.
import { setColorScheme, setTheme, signal, Storage } from "nsh";
import { THEMES, type AppTheme } from "./themes.gen";

export type Appearance = "system" | "light" | "dark";

export const DEFAULT_LIGHT = "Fuji Light";
export const DEFAULT_DARK = "Fuji Dark";

export const appearance = signal<Appearance>("system");
export const lightTheme = signal(DEFAULT_LIGHT);
export const darkTheme = signal(DEFAULT_DARK);

export const lightThemes = THEMES.filter((t) => t.mode === "light");
export const darkThemes = THEMES.filter((t) => t.mode === "dark");

function find(name: string, mode: "light" | "dark"): AppTheme {
  const fallback = mode === "light" ? DEFAULT_LIGHT : DEFAULT_DARK;
  return (
    THEMES.find((t) => t.mode === mode && t.name === name) ??
    THEMES.find((t) => t.name === fallback)!
  );
}

/** Shows the chosen themes and appearance. */
export function applyTheme() {
  setTheme({
    cssVars: {
      light: find(lightTheme(), "light").vars,
      dark: find(darkTheme(), "dark").vars,
    },
  });
  setColorScheme(appearance());
}

/** Reads the saved choice and shows it; Fuji Light / Fuji Dark until one is saved. */
export async function loadTheme() {
  try {
    const a = await Storage.getItem("appearance");
    if (a === "light" || a === "dark" || a === "system") appearance.set(a);
    lightTheme.set(find((await Storage.getItem("lightTheme")) ?? DEFAULT_LIGHT, "light").name);
    darkTheme.set(find((await Storage.getItem("darkTheme")) ?? DEFAULT_DARK, "dark").name);
  } catch {
    // Keep the defaults.
  }
  applyTheme();
}

export async function setAppearance(a: Appearance) {
  appearance.set(a);
  applyTheme();
  await Storage.setItem("appearance", a);
}

export async function pickTheme(mode: "light" | "dark", name: string) {
  (mode === "light" ? lightTheme : darkTheme).set(name);
  applyTheme();
  await Storage.setItem(mode === "light" ? "lightTheme" : "darkTheme", name);
}
