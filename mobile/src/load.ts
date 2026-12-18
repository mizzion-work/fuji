// Loading a page's data from Fuji, again whenever Fuji says its repository changed.
import { effect, signal, untracked } from "nsh";
import { messageOf } from "./link";
import { changed } from "./store";

export function loader<T>(repo: string, fetch: () => Promise<T>) {
  const data = signal<T | null>(null);
  const error = signal<string | null>(null);
  const busy = signal(false);
  let seq = 0;
  const load = async () => {
    const mine = ++seq;
    busy.set(true);
    try {
      const v = await fetch();
      if (mine === seq) {
        data.set(v);
        error.set(null);
      }
    } catch (e) {
      if (mine === seq) error.set(messageOf(e));
    } finally {
      if (mine === seq) busy.set(false);
    }
  };
  let first = true;
  effect(() => {
    const c = changed();
    if (first) {
      first = false;
      untracked(() => void load());
    } else if (c.repo === repo) {
      untracked(() => void load());
    }
  });
  return { data, error, busy, load };
}
