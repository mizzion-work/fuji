// The navigation stack's state, created once; pages import it to navigate.
import { createNavStack } from "nsh/base";
import type { Side } from "./proto";

export type Route =
  | { name: "inbox" }
  | { name: "item"; repo: string; key: string }
  | { name: "files"; repo: string; key: string }
  | { name: "file"; repo: string; key: string; path: string }
  | { name: "line"; repo: string; key: string; path: string; side: Side; line: number; code: string; head: string }
  | { name: "terminals" }
  | { name: "terminal"; id: number; title: string }
  | { name: "settings" };

export const nav = createNavStack<Route>([{ name: "inbox" }]);
