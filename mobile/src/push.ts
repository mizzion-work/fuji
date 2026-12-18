// Push: "something needs you" pings when the app is closed.
//
// Fuji never sees the device token. The phone registers its token with a
// push relay (POST {relay}/v1/register → { handle }), then gives Fuji only
// the relay and the handle (SetPush). The relay needs the user's own APNs
// key (iOS) or Firebase project (Android); until those exist, or while the
// relay is the placeholder below, push stays off and the app still shows
// local notifications while it runs.
import { platform, signal, Storage } from "nsh";
import { Push } from "nsh-extra";
import { fuji, messageOf } from "./link";
import { cleanRelay } from "./model";

/** A placeholder: change it to your own relay (see README.md). */
export const PLACEHOLDER_RELAY = "https://fuji-push.example.workers.dev";

export const relayUrl = signal(PLACEHOLDER_RELAY);
/** One plain line for Settings. */
export const pushStatus = signal("Checking push…");

let listening = false;
let lastToken: string | null = null;

export async function loadPushSettings() {
  try {
    relayUrl.set((await Storage.getItem("relayUrl")) ?? PLACEHOLDER_RELAY);
  } catch {
    // Keep the placeholder.
  }
}

/** Saves the relay URL (https only); registers again with it. */
export async function setRelay(url: string): Promise<string | null> {
  const clean = cleanRelay(url);
  if (!clean) return "The relay URL must start with https://.";
  relayUrl.set(clean);
  await Storage.setItem("relayUrl", clean);
  await setupPush();
  return null;
}

/** Registers for push where the build can; otherwise says why in one line. */
export async function setupPush(onPress?: () => void) {
  let available = false;
  try {
    available = await Push.available();
  } catch {
    available = false;
  }
  if (!available) {
    pushStatus.set(
      platform.os === "android"
        ? "Push needs a Firebase binding in this build. Notifications show while the app is open."
        : "Push isn't available in this build. Notifications show while the app is open.",
    );
    return;
  }
  if (relayUrl() === PLACEHOLDER_RELAY) {
    pushStatus.set("Push is off: set your own push relay URL below. Notifications show while the app is open.");
    return;
  }
  if (!listening) {
    listening = true;
    Push.on("token", ({ token }) => void register(token));
    Push.on("press", () => onPress?.());
  }
  pushStatus.set("Waiting for a push token from the system…");
  if (lastToken) void register(lastToken);
  Push.register().catch((e) => pushStatus.set(`Push isn't registered: ${messageOf(e)}`));
}

async function register(token: string) {
  lastToken = token;
  const relay = relayUrl();
  if (relay === PLACEHOLDER_RELAY) return;
  try {
    const res = await fetch(`${relay}/v1/register`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ platform: platform.os === "ios" ? "ios" : "android", token }),
    });
    if (!res.ok) throw new Error(`the relay answered ${res.status}`);
    const { handle } = (await res.json()) as { handle?: string };
    if (!handle) throw new Error("the relay sent no handle");
    await fuji.setPush({ relay, handle });
    pushStatus.set(`Push is on, through ${relay.replace(/^https:\/\//, "")}.`);
  } catch (e) {
    pushStatus.set(`Push is off: ${messageOf(e)}`);
  }
}
