// Run with: node --test   (from mobile/push-relay)
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  MAX_BODY,
  MAX_TOKEN,
  PING_TEXT,
  RateLimiter,
  CachedValue,
  apnsJwt,
  apnsRequest,
  base64ToBytes,
  base64url,
  bytesToBase64,
  fcmAssertion,
  fcmRequest,
  fcmUnregistered,
  fromBase64url,
  importHandleKey,
  openHandle,
  parseServiceAccount,
  pemToDer,
  readJsonBody,
  sealHandle,
  targetKey,
  validatePing,
  validateRegister,
} from "../src/core.js";

const IOS_TOKEN = "a1".repeat(32);
const FCM_TOKEN = "dX1y2Z:APA91bH-abc_DEF.123";

function keyB64() {
  return bytesToBase64(crypto.getRandomValues(new Uint8Array(32)));
}

function toPem(der, label = "PRIVATE KEY") {
  const b64 = bytesToBase64(new Uint8Array(der));
  return `-----BEGIN ${label}-----\n${b64.match(/.{1,64}/g).join("\n")}\n-----END ${label}-----\n`;
}

function decodePart(part) {
  return JSON.parse(new TextDecoder().decode(fromBase64url(part)));
}

async function verifyJwt(jwt, publicKey, algo) {
  const [h, c, s] = jwt.split(".");
  const ok = await crypto.subtle.verify(algo, publicKey, fromBase64url(s), new TextEncoder().encode(`${h}.${c}`));
  return { ok, header: decodePart(h), claims: decodePart(c), sigLen: fromBase64url(s).length };
}

async function ecKeyPair() {
  const kp = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  return { pem: toPem(await crypto.subtle.exportKey("pkcs8", kp.privateKey)), publicKey: kp.publicKey };
}

async function rsaKeyPair() {
  const kp = await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  return { pem: toPem(await crypto.subtle.exportKey("pkcs8", kp.privateKey)), publicKey: kp.publicKey };
}

// ------------------------------------------------------------ base64

test("base64url round-trips without padding", () => {
  for (let n = 0; n < 40; n++) {
    const bytes = crypto.getRandomValues(new Uint8Array(n));
    const s = base64url(bytes);
    assert.match(s, /^[A-Za-z0-9_-]*$/);
    assert.deepEqual(fromBase64url(s), bytes);
  }
  assert.throws(() => fromBase64url("ab+/"));
  assert.deepEqual(base64ToBytes(bytesToBase64(new Uint8Array([0, 255, 7]))), new Uint8Array([0, 255, 7]));
});

// ------------------------------------------------------------ handles

test("handle key must be base64 of 32 bytes", async () => {
  await assert.rejects(importHandleKey(undefined), /not set/);
  await assert.rejects(importHandleKey(bytesToBase64(new Uint8Array(16))), /32 bytes/);
  await assert.rejects(importHandleKey("%%%"), /base64/);
  await importHandleKey(keyB64());
});

test("handles seal and open for both platforms", async () => {
  const key = await importHandleKey(keyB64());
  for (const target of [
    { platform: "ios", token: IOS_TOKEN },
    { platform: "android", token: FCM_TOKEN },
  ]) {
    const h = await sealHandle(key, target);
    assert.match(h, /^[A-Za-z0-9_-]+$/);
    assert.ok(!h.includes(target.token));
    assert.equal(fromBase64url(h).length, 12 + 1 + target.token.length + 16);
    assert.deepEqual(await openHandle(key, h), target);
  }
});

test("same token gives a different handle each time (random IV)", async () => {
  const key = await importHandleKey(keyB64());
  const t = { platform: "ios", token: IOS_TOKEN };
  assert.notEqual(await sealHandle(key, t), await sealHandle(key, t));
});

test("bad handles open to null", async () => {
  const key = await importHandleKey(keyB64());
  const other = await importHandleKey(keyB64());
  const h = await sealHandle(key, { platform: "ios", token: IOS_TOKEN });
  assert.equal(await openHandle(other, h), null, "wrong key");
  const bytes = fromBase64url(h);
  bytes[20] ^= 1;
  assert.equal(await openHandle(key, base64url(bytes)), null, "tampered");
  assert.equal(await openHandle(key, h.slice(0, -2)), null, "truncated");
  assert.equal(await openHandle(key, "not a handle!"), null);
  assert.equal(await openHandle(key, ""), null);
  assert.equal(await openHandle(key, 42), null);
  assert.equal(await openHandle(key, "A".repeat(100_000)), null);
});

test("max-size token still fits a handle", async () => {
  const key = await importHandleKey(keyB64());
  const t = { platform: "android", token: "a".repeat(MAX_TOKEN) };
  const h = await sealHandle(key, t);
  assert.ok(validatePing({ handle: h, kind: "in_review" }).ok);
  assert.ok(JSON.stringify({ handle: h, kind: "in_review" }).length < MAX_BODY);
  assert.deepEqual(await openHandle(key, h), t);
});

// ------------------------------------------------------------ validation

test("register validation", () => {
  assert.deepEqual(validateRegister({ platform: "ios", token: IOS_TOKEN }), {
    ok: true,
    value: { platform: "ios", token: IOS_TOKEN },
  });
  assert.ok(validateRegister({ platform: "android", token: FCM_TOKEN }).ok);
  for (const bad of [
    null,
    [],
    "x",
    {},
    { platform: "web", token: IOS_TOKEN },
    { platform: "ios" },
    { platform: "ios", token: "" },
    { platform: "ios", token: 5 },
    { platform: "ios", token: "zz/../x" },
    { platform: "ios", token: "a".repeat(MAX_TOKEN + 1) },
    { platform: "android", token: "has space" },
    { platform: "android", token: "a/b" },
  ]) {
    assert.equal(validateRegister(bad).ok, false, JSON.stringify(bad));
  }
});

test("ping validation", () => {
  assert.ok(validatePing({ handle: "abc", kind: "needs_input" }).ok);
  assert.ok(validatePing({ handle: "abc", kind: "in_review" }).ok);
  assert.ok(validatePing({ handle: "abc", kind: "agent_done" }).ok);
  for (const bad of [
    null,
    { handle: "abc" },
    { handle: "abc", kind: "other" },
    { handle: "", kind: "in_review" },
    { handle: 1, kind: "in_review" },
    { handle: "a".repeat(10_000), kind: "in_review" },
  ]) {
    assert.equal(validatePing(bad).ok, false, JSON.stringify(bad));
  }
});

test("readJsonBody enforces type, size and JSON", async () => {
  const req = (body, headers = { "content-type": "application/json" }) =>
    new Request("https://x/v1/ping", { method: "POST", body, headers });
  assert.deepEqual(await readJsonBody(req('{"a":1}')), { a: 1 });
  assert.deepEqual(await readJsonBody(req('{"a":1}', { "content-type": "application/json; charset=utf-8" })), { a: 1 });
  await assert.rejects(readJsonBody(req('{"a":1}', { "content-type": "text/plain" })), (e) => e.status === 415);
  await assert.rejects(readJsonBody(req("{oops")), (e) => e.status === 400);
  await assert.rejects(readJsonBody(req("x".repeat(MAX_BODY + 1))), (e) => e.status === 413);
  // A lying Content-Length doesn't get past the streaming cap.
  const stream = new ReadableStream({
    start(c) {
      for (let i = 0; i < 20; i++) c.enqueue(new Uint8Array(1024).fill(32));
      c.close();
    },
  });
  const lying = new Request("https://x/", {
    method: "POST",
    body: stream,
    duplex: "half",
    headers: { "content-type": "application/json" },
  });
  await assert.rejects(readJsonBody(lying), (e) => e.status === 413);
});

// ------------------------------------------------------------ rate limit

test("rate limiter allows one per gap per key", () => {
  const rl = new RateLimiter(15_000, 100);
  assert.equal(rl.allow("a", 0), true);
  assert.equal(rl.allow("a", 14_999), false);
  assert.equal(rl.allow("b", 1), true);
  assert.equal(rl.allow("a", 15_000), true);
  assert.equal(rl.allow("a", 20_000), false);
});

test("rate limiter map stays bounded", () => {
  const rl = new RateLimiter(15_000, 50);
  for (let i = 0; i < 1000; i++) assert.equal(rl.allow(`k${i}`, i), true);
  assert.ok(rl.size <= 50);
  // The newest keys are still limited.
  assert.equal(rl.allow("k999", 1000), false);
  // Expired entries are dropped first when full.
  const rl2 = new RateLimiter(10, 3);
  rl2.allow("x", 0);
  rl2.allow("y", 0);
  rl2.allow("z", 100);
  rl2.allow("w", 101);
  assert.equal(rl2.size, 2);
  assert.equal(rl2.allow("z", 105), false);
});

test("targetKey is short and stable and hides the token", async () => {
  const t = { platform: "ios", token: IOS_TOKEN };
  const k = await targetKey(t);
  assert.equal(k, await targetKey({ ...t }));
  assert.notEqual(k, await targetKey({ platform: "android", token: IOS_TOKEN }));
  assert.ok(k.length < 30 && !k.includes(IOS_TOKEN));
});

// ------------------------------------------------------------ PEM + JWT

test("pemToDer accepts PKCS#8, escaped newlines; rejects others", async () => {
  const { pem } = await ecKeyPair();
  const der = pemToDer(pem);
  assert.deepEqual(pemToDer(pem.replace(/\n/g, "\\n")), der);
  assert.deepEqual(pemToDer(`  ${pem.replace(/\n/g, "\r\n")}  `), der);
  assert.throws(() => pemToDer(undefined));
  assert.throws(() => pemToDer("hello"), /PEM/);
  assert.throws(() => pemToDer(pem.replace(/PRIVATE KEY/g, "EC PRIVATE KEY")), /PKCS#8/);
});

test("APNs JWT is ES256 with kid/iss/iat and verifies", async () => {
  const { pem, publicKey } = await ecKeyPair();
  const jwt = await apnsJwt({ keyPem: pem, keyId: "ABC123DEFG", teamId: "TEAM123456" }, 1_800_000_000);
  const r = await verifyJwt(jwt, publicKey, { name: "ECDSA", hash: "SHA-256" });
  assert.equal(r.ok, true);
  assert.equal(r.sigLen, 64, "raw r||s, not DER");
  assert.deepEqual(r.header, { alg: "ES256", kid: "ABC123DEFG" });
  assert.deepEqual(r.claims, { iss: "TEAM123456", iat: 1_800_000_000 });
});

test("FCM assertion is RS256 with the right claims and verifies", async () => {
  const { pem, publicKey } = await rsaKeyPair();
  const sa = parseServiceAccount(
    JSON.stringify({
      type: "service_account",
      project_id: "fuji-test",
      private_key_id: "kid1",
      private_key: pem,
      client_email: "relay@fuji-test.iam.gserviceaccount.com",
    }),
  );
  const jwt = await fcmAssertion(sa, 1_800_000_000);
  const r = await verifyJwt(jwt, publicKey, { name: "RSASSA-PKCS1-v1_5" });
  assert.equal(r.ok, true);
  assert.deepEqual(r.header, { alg: "RS256", typ: "JWT", kid: "kid1" });
  assert.deepEqual(r.claims, {
    iss: "relay@fuji-test.iam.gserviceaccount.com",
    scope: "https://www.googleapis.com/auth/firebase.messaging",
    aud: "https://oauth2.googleapis.com/token",
    iat: 1_800_000_000,
    exp: 1_800_003_600,
  });
});

test("parseServiceAccount rejects incomplete JSON", () => {
  assert.throws(() => parseServiceAccount(undefined), /not set/);
  assert.throws(() => parseServiceAccount("{"), /not JSON/);
  assert.throws(() => parseServiceAccount('{"project_id":"p","client_email":"e"}'), /private_key/);
});

test("CachedValue expires and is tied to its tag", () => {
  const c = new CachedValue();
  c.set("a", "tok", 1000);
  assert.equal(c.get("a", 999), "tok");
  assert.equal(c.get("a", 1000), null);
  assert.equal(c.get("b", 0), null);
  c.clear();
  assert.equal(c.get("a", 0), null);
});

// ------------------------------------------------------------ requests

test("APNs request shape", () => {
  const { url, init } = apnsRequest({ token: IOS_TOKEN, kind: "needs_input", jwt: "J", topic: "dev.fuji.app", sandbox: false });
  assert.equal(url, `https://api.push.apple.com/3/device/${IOS_TOKEN}`);
  assert.equal(init.method, "POST");
  assert.equal(init.headers.authorization, "bearer J");
  assert.equal(init.headers["apns-topic"], "dev.fuji.app");
  assert.equal(init.headers["apns-push-type"], "alert");
  assert.equal(init.headers["apns-priority"], "10");
  assert.equal(init.headers["apns-collapse-id"], "fuji-needs_input");
  assert.deepEqual(JSON.parse(init.body), {
    aps: { alert: { title: "fuji", body: "An agent needs your answer" }, sound: "default", "thread-id": "fuji" },
  });
  const sb = apnsRequest({ token: IOS_TOKEN, kind: "in_review", jwt: "J", topic: "t", sandbox: true });
  assert.ok(sb.url.startsWith("https://api.sandbox.push.apple.com/3/device/"));
});

test("FCM request shape", () => {
  const { url, init } = fcmRequest({ token: FCM_TOKEN, kind: "in_review", accessToken: "A", projectId: "fuji-test" });
  assert.equal(url, "https://fcm.googleapis.com/v1/projects/fuji-test/messages:send");
  assert.equal(init.headers.authorization, "Bearer A");
  assert.deepEqual(JSON.parse(init.body), {
    message: {
      token: FCM_TOKEN,
      notification: { title: "fuji", body: "Work is ready for review" },
      android: { priority: "high", collapse_key: "fuji-in_review" },
    },
  });
});

test("ping text is exactly the three allowed lines", () => {
  assert.deepEqual({ ...PING_TEXT }, {
    needs_input: "An agent needs your answer",
    in_review: "Work is ready for review",
    agent_done: "An agent finished",
  });
});

test("fcmUnregistered", () => {
  assert.equal(
    fcmUnregistered({
      error: {
        code: 404,
        status: "NOT_FOUND",
        details: [{ "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", errorCode: "UNREGISTERED" }],
      },
    }),
    true,
  );
  assert.equal(fcmUnregistered({ error: { status: "INVALID_ARGUMENT", details: [] } }), false);
  assert.equal(fcmUnregistered(null), false);
});
