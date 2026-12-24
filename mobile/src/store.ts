// The app's state: the paired computer, its overview and the event stream.
// Pages read these signals and call these functions; nothing else talks to
// Fuji for the whole app.
import { Notifications, signal } from "nsh";
import { fuji, messageOf, nextEvent, pairedComputer } from "./link";
import { type Event, FEATURE_TERMINAL, type Overview } from "./proto";

/** The paired computer's name; null shows the pairing screen. */
export const computer = signal<string | null>(null);
export const overview = signal<Overview | null>(null);
export const loading = signal(false);
export const loadError = signal<string | null>(null);
/** This Fuji has terminals for phones (older ones don't; whether it allows them, the page says). */
export const hasTerminals = signal(false);
/** Whether the event stream reaches Fuji now. */
export const online = signal<"connecting" | "online" | "offline">("connecting");
/** The last problem with the event stream, shown under the inbox's title. */
export const streamError = signal<string | null>(null);
/** Bumped for every change Fuji reports, with the repository: open pages reload. */
export const changed = signal<{ repo: string; n: number }>({ repo: "", n: 0 });

/** Reads the pairing kept on the phone; starts loading when there is one. */
export function start() {
  computer.set(pairedComputer());
  if (computer()) {
    void refresh();
    startEvents();
  }
}

/** After pairing: the inbox, its events, and the notification prompt. */
export function paired(name: string) {
  computer.set(name);
  overview.set(null);
  void refresh();
  startEvents();
  void Notifications.requestPermission().catch(() => {});
}

/** After forgetting: back to the pairing screen. */
export function unpaired() {
  computer.set(null);
  overview.set(null);
  hasTerminals.set(false);
  loadError.set(null);
  stopEvents();
}

export async function refresh() {
  if (!computer()) return;
  loading.set(true);
  try {
    const o = await fuji.overview();
    overview.set(o);
    loadError.set(null);
    if (o.computer && o.computer !== computer()) computer.set(o.computer);
    // Each time: the computer's Fuji may have been updated.
    hasTerminals.set((await fuji.hello()).features?.includes(FEATURE_TERMINAL) ?? false);
  } catch (e) {
    loadError.set(messageOf(e));
  } finally {
    loading.set(false);
  }
}

let generation = 0;
let refreshTimer: number | undefined;

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Listens to Fuji's events for as long as the phone is paired. */
export function startEvents() {
  const mine = ++generation;
  void (async () => {
    while (mine === generation && computer()) {
      const asked = Date.now();
      try {
        const e = await nextEvent();
        if (mine !== generation) return;
        online.set("online");
        streamError.set(null);
        if (e) handle(e);
        // A wait that ends at once is no wait: don't spin.
        else if (Date.now() - asked < 1000) await sleep(1000);
      } catch (err) {
        if (mine !== generation) return;
        online.set("offline");
        streamError.set(messageOf(err));
        await sleep(5000);
      }
    }
  })();
}

export function stopEvents() {
  generation++;
  online.set("connecting");
}

function handle(e: Event) {
  if (e.kind === "unknown") return;
  if (e.kind === "agent") {
    // Nothing on the board changed: only tell the person.
    void notifyAgent(e);
    return;
  }
  changed.set({ repo: e.repo, n: changed().n + 1 });
  // Several changes in a row: one reload.
  if (refreshTimer !== undefined) clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => {
    refreshTimer = undefined;
    void refresh();
  }, 300);
  if (e.kind === "attention") void notify(e);
}

/** A local notification while the app runs; the glyph and label say the state. */
async function notify(e: Extract<Event, { kind: "attention" }>) {
  try {
    if ((await Notifications.permission()) !== "granted") return;
    const what = e.state === "needs_input" ? "? An agent asks you something" : "◉ Ready for your review";
    await Notifications.show({ id: `${e.repo}:${e.key}`, title: what, body: e.title || e.key });
  } catch {
    // No notifications here: the inbox shows it anyway.
  }
}

/** An agent's question or finished turn; the glyph and words say which. */
async function notifyAgent(e: Extract<Event, { kind: "agent" }>) {
  try {
    if ((await Notifications.permission()) !== "granted") return;
    const title = e.needs_you ? `? ${e.agent} needs you` : `✓ ${e.agent} finished`;
    const body = e.text ? `${e.place}: ${e.text}` : e.place;
    // One notification per agent and place: a newer one replaces it.
    await Notifications.show({ id: `agent:${e.repo}:${e.key ?? e.place}:${e.agent}`, title, body });
  } catch {
    // No notifications here.
  }
}
