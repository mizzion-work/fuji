import { readFileSync } from "node:fs";
import { resolve } from "node:path";

// The app version comes from the workspace Cargo.toml so the site never drifts from it.
const cargo = readFileSync(resolve(import.meta.dirname, "../Cargo.toml"), "utf8");
const version = /\[workspace\.package\][^[]*?version\s*=\s*"([^"]+)"/s.exec(cargo)?.[1] ?? "0.0.0";

export const define = { __FUJI_VERSION__: JSON.stringify(version) };
