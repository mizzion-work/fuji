// End-to-end through src/index.ts with fetch stubbed. Needs Node's
// built-in type stripping (on by default from Node 22.18 / 23.6).
import { test, beforeEach } from "node:test";
import assert from "node:assert/strict";
import { bytesToBase64, fromBase64url } from "../src/core.js";

const worker = (await import("../src/index.ts")).default;

const IOS_TOKEN = "b2".repeat(32);
const FCM_TOKEN = "fcm:APA91b-token_1";

function toPem(der) {
  const b64 = bytesToBase64(new Uint8Array(der));
  return `-----BEGIN PRIVATE KEY-----\n${b64.match(/.{1,64}/g).join("\n")}\n-----END PRIVATE KEY-----\n`;
}

const ec = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
const rsa = await crypto.subtle.generateKey(
  { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
  true,
  ["sign", "verify"],
);

const ENV = {
  HANDLE_KEY: bytesToBase64(crypto.getRandomValues(new Uint8Array(32))),
  APNS_KEY: toPem(await crypto.subtle.exportKey("pkcs8", ec.privateKey)),
  APNS_KEY_ID: "KEYID12345",
  APNS_TEAM_ID: "TEAMID1234",
  APNS_TOPIC: "dev.fuji.mobile",
  APNS_ENV: "sandbox",
  FCM_SERVICE_ACCOUNT: JSON.stringify({
    project_id: "fuji-proj",
    private_key_id: "k1",
    private_key: toPem(await crypto.subtle.exportKey("pkcs8", rsa.privateKey)),
    client_email: "relay@fuji-proj.iam.gserviceaccount.com",
  }),
};

/** @type {{ url: string, init: any }[]} */
let calls = [];
/** @type {(url: string, init: any) => Response} */
let reply = () => new Response(null, { status: 200 });
globalThis.fetch = async (url, init) => {
  calls.push({ url: String(url), init });
  return reply(String(url), init);
};
beforeEach(() => {
  calls = [];
  reply = (url) =>
    url.includes("oauth2")
      ? Response.json({ access_token: "ya29.test", expires_in: 3599 })
      : new Response(null, { status: 200 });
});

const post = (path, body, env = ENV, headers = { "content-type": "application/json" }) =>
  worker.fetch(
    new Request(`https://relay.test${path}`, {
      method: "POST",
      headers,
      body: typeof body === "string" ? body : JSON.stringify(body),
    }),
    env,
  );

async function register(platform, token, env = ENV) {
  const res = await post("/v1/register", { platform, token }, env);
  assert.equal(res.status, 200);
  const { handle } = await res.json();
  return handle;
}

test("GET / and 404s", async () => {
  const res = await worker.fetch(new Request("https://relay.test/"), ENV);
  assert.equal(res.status, 200);
  assert.equal(await res.text(), "fuji push relay");
  assert.equal((await worker.fetch(new Request("https://relay.test/nope"), ENV)).status, 404);
  assert.equal((await worker.fetch(new Request("https://relay.test/v1/ping"), ENV)).status, 404);
  assert.equal(calls.length, 0);
});

test("register validates and returns an opaque handle", async () => {
  const handle = await register("ios", IOS_TOKEN);
  assert.match(handle, /^[A-Za-z0-9_-]+$/);
  assert.equal((await post("/v1/register", { platform: "web", token: "x" })).status, 400);
  assert.equal((await post("/v1/register", "{bad")).status, 400);
  assert.equal((await post("/v1/register", "x".repeat(9000))).status, 413);
  assert.equal(
    (await post("/v1/register", { platform: "ios", token: IOS_TOKEN }, ENV, { "content-type": "text/plain" })).status,
    415,
  );
  const noKey = await post("/v1/register", { platform: "ios", token: IOS_TOKEN }, { ...ENV, HANDLE_KEY: undefined });
  assert.equal(noKey.status, 503);
});

test("iOS ping goes to APNs sandbox with a verifiable JWT", async () => {
  const handle = await register("ios", IOS_TOKEN);
  const res = await post("/v1/ping", { handle, kind: "needs_input" });
  assert.equal(res.status, 202);
  assert.equal(calls.length, 1);
  const { url, init } = calls[0];
  assert.equal(url, `https://api.sandbox.push.apple.com/3/device/${IOS_TOKEN}`);
  assert.equal(init.headers["apns-topic"], "dev.fuji.mobile");
  assert.equal(init.headers["apns-collapse-id"], "fuji-needs_input");
  assert.equal(JSON.parse(init.body).aps.alert.body, "An agent needs your answer");
  const jwt = init.headers.authorization.replace(/^bearer /, "");
  const [h, c, s] = jwt.split(".");
  const ok = await crypto.subtle.verify(
    { name: "ECDSA", hash: "SHA-256" },
    ec.publicKey,
    fromBase64url(s),
    new TextEncoder().encode(`${h}.${c}`),
  );
  assert.ok(ok);

  // Rate limited for 15 s per device, even with a fresh handle for it.
  const again = await post("/v1/ping", { handle: await register("ios", IOS_TOKEN), kind: "in_review" });
  assert.equal(again.status, 429);
  assert.equal(calls.length, 1);
});

test("JWT is cached across pings", async () => {
  await post("/v1/ping", { handle: await register("ios", "c3".repeat(32)), kind: "in_review" });
  await post("/v1/ping", { handle: await register("ios", "d4".repeat(32)), kind: "in_review" });
  assert.equal(calls.length, 2);
  assert.equal(calls[0].init.headers.authorization, calls[1].init.headers.authorization);
});

test("APNs 410 maps to 410", async () => {
  reply = () => Response.json({ reason: "Unregistered" }, { status: 410 });
  const res = await post("/v1/ping", { handle: await register("ios", "e5".repeat(32)), kind: "in_review" });
  assert.equal(res.status, 410);
});

test("APNs other errors map to 502", async () => {
  reply = () => Response.json({ reason: "BadDeviceToken" }, { status: 400 });
  const res = await post("/v1/ping", { handle: await register("ios", "f6".repeat(32)), kind: "in_review" });
  assert.equal(res.status, 502);
});

test("bad handle is 400 with no detail", async () => {
  const res = await post("/v1/ping", { handle: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", kind: "in_review" });
  assert.equal(res.status, 400);
  assert.equal(await res.text(), "");
  const other = await register("ios", IOS_TOKEN, {
    ...ENV,
    HANDLE_KEY: bytesToBase64(crypto.getRandomValues(new Uint8Array(32))),
  });
  assert.equal((await post("/v1/ping", { handle: other, kind: "in_review" })).status, 400);
  assert.equal((await post("/v1/ping", { handle: "x", kind: "nope" })).status, 400);
  assert.equal(calls.length, 0);
});

test("Android ping gets an OAuth token then calls FCM; token is cached", async () => {
  const res = await post("/v1/ping", { handle: await register("android", FCM_TOKEN), kind: "in_review" });
  assert.equal(res.status, 202);
  assert.equal(calls.length, 2);
  assert.equal(calls[0].url, "https://oauth2.googleapis.com/token");
  const form = new URLSearchParams(calls[0].init.body);
  assert.equal(form.get("grant_type"), "urn:ietf:params:oauth:grant-type:jwt-bearer");
  const [h, c, s] = form.get("assertion").split(".");
  assert.ok(
    await crypto.subtle.verify(
      { name: "RSASSA-PKCS1-v1_5" },
      rsa.publicKey,
      fromBase64url(s),
      new TextEncoder().encode(`${h}.${c}`),
    ),
  );
  assert.equal(calls[1].url, "https://fcm.googleapis.com/v1/projects/fuji-proj/messages:send");
  assert.equal(calls[1].init.headers.authorization, "Bearer ya29.test");
  assert.deepEqual(JSON.parse(calls[1].init.body).message.android, { priority: "high", collapse_key: "fuji-in_review" });

  calls = [];
  await post("/v1/ping", { handle: await register("android", "other-token"), kind: "needs_input" });
  assert.equal(calls.length, 1, "no second token fetch");
});

test("FCM UNREGISTERED maps to 410", async () => {
  reply = (url) =>
    url.includes("oauth2")
      ? Response.json({ access_token: "ya29.test", expires_in: 3599 })
      : Response.json(
          { error: { code: 404, status: "NOT_FOUND", details: [{ errorCode: "UNREGISTERED" }] } },
          { status: 404 },
        );
  const res = await post("/v1/ping", { handle: await register("android", "gone-token"), kind: "in_review" });
  assert.equal(res.status, 410);
});

test("missing credentials give 503 per platform", async () => {
  const ios = await register("ios", "a9".repeat(32));
  const r1 = await post("/v1/ping", { handle: ios, kind: "in_review" }, { ...ENV, APNS_KEY: undefined });
  assert.equal(r1.status, 503);
  assert.deepEqual(await r1.json(), { error: "ios push is not configured" });
  const and = await register("android", "noconf-token");
  const r2 = await post("/v1/ping", { handle: and, kind: "in_review" }, { ...ENV, FCM_SERVICE_ACCOUNT: undefined });
  assert.equal(r2.status, 503);
  assert.deepEqual(await r2.json(), { error: "android push is not configured" });
  assert.equal(calls.length, 0);
});
