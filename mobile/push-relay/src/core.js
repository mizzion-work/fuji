// Pure parts of the fuji push relay: handle sealing, JWT signing, PEM
// parsing, request validation and the in-memory rate limiter. Plain modern
// JS with JSDoc types so it runs unchanged in Workers and in `node --test`.
// Only WebCrypto and standard web APIs; no dependencies.

/** @typedef {"ios" | "android"} Platform */
/** @typedef {"needs_input" | "in_review" | "agent_done"} Kind */
/** @typedef {{ platform: Platform, token: string }} Target */

export const MAX_BODY = 8 * 1024;
export const MAX_TOKEN = 4096;
/** iv (12) + platform byte (1) + token (≤ 4096) + GCM tag (16), base64url. */
export const MAX_HANDLE = Math.ceil(((12 + 1 + MAX_TOKEN + 16) * 4) / 3);
const MIN_HANDLE_BYTES = 12 + 1 + 1 + 16;
const HANDLE_AAD = new TextEncoder().encode("fuji-handle-v1");

/** The only words a ping ever carries. */
export const PING_TEXT = Object.freeze({
  needs_input: "An agent needs your answer",
  in_review: "Work is ready for review",
  agent_done: "An agent finished",
});

const PLATFORM_CODE = { ios: 1, android: 2 };
/** @type {Record<number, Platform>} */
const CODE_PLATFORM = { 1: "ios", 2: "android" };

// ------------------------------------------------------------ base64

/** @param {Uint8Array} bytes */
export function bytesToBase64(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(s);
}

/** @param {string} b64 @returns {Uint8Array<ArrayBuffer>} */
export function base64ToBytes(b64) {
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

/** @param {Uint8Array} bytes */
export function base64url(bytes) {
  return bytesToBase64(bytes).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** @param {string} s @returns {Uint8Array<ArrayBuffer>} */
export function fromBase64url(s) {
  if (!/^[A-Za-z0-9_-]*$/.test(s)) throw new Error("not base64url");
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/");
  return base64ToBytes(b64 + "=".repeat((4 - (b64.length % 4)) % 4));
}

/** @param {string} s */
const utf8 = (s) => new TextEncoder().encode(s);

// ------------------------------------------------------------ handles

/**
 * Imports HANDLE_KEY (base64 of exactly 32 bytes) as an AES-256-GCM key.
 * @param {string | undefined} b64
 * @returns {Promise<CryptoKey>}
 */
export async function importHandleKey(b64) {
  if (!b64) throw new Error("HANDLE_KEY is not set");
  let raw;
  try {
    raw = base64ToBytes(b64.trim());
  } catch {
    throw new Error("HANDLE_KEY is not base64");
  }
  if (raw.length !== 32) throw new Error("HANDLE_KEY must be 32 bytes");
  return crypto.subtle.importKey("raw", raw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
}

/**
 * Seals a platform + token into an opaque handle:
 * base64url(iv || AES-256-GCM(platformByte || token)).
 * @param {CryptoKey} key
 * @param {Target} target
 * @returns {Promise<string>}
 */
export async function sealHandle(key, target) {
  const token = utf8(target.token);
  const plain = new Uint8Array(1 + token.length);
  plain[0] = PLATFORM_CODE[target.platform];
  plain.set(token, 1);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: HANDLE_AAD }, key, plain),
  );
  const out = new Uint8Array(12 + ct.length);
  out.set(iv, 0);
  out.set(ct, 12);
  return base64url(out);
}

/**
 * Opens a handle. Returns null for anything that isn't a handle this key
 * sealed (bad encoding, wrong key, tampered, bad contents).
 * @param {CryptoKey} key
 * @param {unknown} handle
 * @returns {Promise<Target | null>}
 */
export async function openHandle(key, handle) {
  if (typeof handle !== "string" || handle.length > MAX_HANDLE) return null;
  let bytes;
  try {
    bytes = fromBase64url(handle);
  } catch {
    return null;
  }
  if (bytes.length < MIN_HANDLE_BYTES) return null;
  let plain;
  try {
    plain = new Uint8Array(
      await crypto.subtle.decrypt(
        { name: "AES-GCM", iv: bytes.subarray(0, 12), additionalData: HANDLE_AAD },
        key,
        bytes.subarray(12),
      ),
    );
  } catch {
    return null;
  }
  const platform = /** @type {Platform | undefined} */ (CODE_PLATFORM[plain[0]]);
  if (!platform) return null;
  let token;
  try {
    token = new TextDecoder("utf-8", { fatal: true }).decode(plain.subarray(1));
  } catch {
    return null;
  }
  return validToken(platform, token) ? { platform, token } : null;
}

// ------------------------------------------------------------ validation

/**
 * APNs tokens are hex. FCM tokens are base64url-ish with ':' separators.
 * Both end up in a URL or JSON, so keep them to a safe alphabet.
 * @param {Platform} platform
 * @param {unknown} token
 */
export function validToken(platform, token) {
  if (typeof token !== "string" || token.length === 0 || token.length > MAX_TOKEN) return false;
  return platform === "ios" ? /^[0-9A-Fa-f]+$/.test(token) : /^[A-Za-z0-9_:.\-]+$/.test(token);
}

/**
 * @param {unknown} body
 * @returns {{ ok: true, value: Target } | { ok: false, error: string }}
 */
export function validateRegister(body) {
  if (!isObject(body)) return { ok: false, error: "body must be a JSON object" };
  const { platform, token } = body;
  if (platform !== "ios" && platform !== "android") {
    return { ok: false, error: 'platform must be "ios" or "android"' };
  }
  if (!validToken(platform, token)) return { ok: false, error: "token is not valid" };
  return { ok: true, value: { platform, token: /** @type {string} */ (token) } };
}

/**
 * @param {unknown} body
 * @returns {{ ok: true, value: { handle: string, kind: Kind } } | { ok: false, error: string }}
 */
export function validatePing(body) {
  if (!isObject(body)) return { ok: false, error: "body must be a JSON object" };
  const { handle, kind } = body;
  if (typeof handle !== "string" || handle.length === 0 || handle.length > MAX_HANDLE) {
    return { ok: false, error: "bad handle" };
  }
  if (kind !== "needs_input" && kind !== "in_review" && kind !== "agent_done") {
    return { ok: false, error: 'kind must be "needs_input", "in_review" or "agent_done"' };
  }
  return { ok: true, value: { handle, kind } };
}

/** @param {unknown} v @returns {v is Record<string, unknown>} */
function isObject(v) {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

export class BodyError extends Error {
  /** @param {number} status @param {string} message */
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

/**
 * Reads a JSON request body of at most `max` bytes without trusting
 * Content-Length. Throws BodyError (413 / 415 / 400).
 * @param {Request} request
 * @param {number} [max]
 * @returns {Promise<unknown>}
 */
export async function readJsonBody(request, max = MAX_BODY) {
  const type = (request.headers.get("content-type") || "").toLowerCase();
  if (!/^application\/json\s*(;|$)/.test(type)) throw new BodyError(415, "expected application/json");
  const declared = Number(request.headers.get("content-length"));
  if (Number.isFinite(declared) && declared > max) throw new BodyError(413, "body too large");
  if (!request.body) throw new BodyError(400, "empty body");
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      await reader.cancel().catch(() => {});
      throw new BodyError(413, "body too large");
    }
    chunks.push(value);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.byteLength;
  }
  try {
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(all));
  } catch {
    throw new BodyError(400, "body is not JSON");
  }
}

// ------------------------------------------------------------ rate limit

/**
 * Per-isolate "at most one per gap" limiter with a bounded map. When full,
 * expired entries go first, then the oldest. No storage, so it only slows a
 * single isolate down; that is enough to stop a stuck client hammering.
 */
export class RateLimiter {
  /** @param {number} gapMs @param {number} maxEntries */
  constructor(gapMs, maxEntries) {
    this.gapMs = gapMs;
    this.maxEntries = maxEntries;
    /** @type {Map<string, number>} */
    this.seen = new Map();
  }

  /** @param {string} key @param {number} [now] @returns {boolean} */
  allow(key, now = Date.now()) {
    const last = this.seen.get(key);
    if (last !== undefined && now - last < this.gapMs) return false;
    this.seen.delete(key); // re-insert so Map order stays oldest-first
    if (this.seen.size >= this.maxEntries) this.evict(now);
    this.seen.set(key, now);
    return true;
  }

  /** @param {number} now */
  evict(now) {
    for (const [k, t] of this.seen) {
      if (now - t >= this.gapMs) this.seen.delete(k);
      else break; // oldest-first, so the rest are newer
    }
    while (this.seen.size >= this.maxEntries) {
      const oldest = this.seen.keys().next().value;
      if (oldest === undefined) break;
      this.seen.delete(oldest);
    }
  }

  get size() {
    return this.seen.size;
  }
}

/**
 * A short key for the limiter, so the map never holds raw device tokens.
 * @param {Target} t
 */
export async function targetKey(t) {
  const d = await crypto.subtle.digest("SHA-256", utf8(`${t.platform}:${t.token}`));
  return base64url(new Uint8Array(d).subarray(0, 16));
}

// ------------------------------------------------------------ PEM + JWT

/**
 * Turns a PKCS#8 PEM ("BEGIN PRIVATE KEY") into DER bytes. Accepts the
 * literal "\n" escapes that secrets pasted from JSON often carry.
 * @param {string | undefined} pem
 * @returns {Uint8Array<ArrayBuffer>}
 */
export function pemToDer(pem) {
  if (!pem) throw new Error("no key");
  const text = pem.replace(/\\n/g, "\n").trim();
  const m = text.match(/-----BEGIN ([A-Z0-9 ]+)-----([\s\S]*?)-----END \1-----/);
  if (!m) throw new Error("not a PEM key");
  if (m[1] !== "PRIVATE KEY") {
    throw new Error(`expected a PKCS#8 "PRIVATE KEY" PEM, got "${m[1]}"`);
  }
  const body = m[2].replace(/\s+/g, "");
  try {
    return base64ToBytes(body);
  } catch {
    throw new Error("PEM body is not base64");
  }
}

/** @param {string | undefined} pem */
export function importEs256Key(pem) {
  return crypto.subtle.importKey("pkcs8", pemToDer(pem), { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
}

/** @param {string | undefined} pem */
export function importRs256Key(pem) {
  return crypto.subtle.importKey(
    "pkcs8",
    pemToDer(pem),
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"],
  );
}

/**
 * Builds and signs a compact JWS. ES256 signatures from WebCrypto are
 * already raw r||s, which is what JWS wants.
 * @param {Record<string, unknown>} header must include alg ES256 or RS256
 * @param {Record<string, unknown>} claims
 * @param {CryptoKey} key
 * @returns {Promise<string>}
 */
export async function signJwt(header, claims, key) {
  const input = `${base64url(utf8(JSON.stringify(header)))}.${base64url(utf8(JSON.stringify(claims)))}`;
  let algo;
  if (header.alg === "ES256") algo = { name: "ECDSA", hash: "SHA-256" };
  else if (header.alg === "RS256") algo = { name: "RSASSA-PKCS1-v1_5" };
  else throw new Error(`unsupported alg ${String(header.alg)}`);
  const sig = new Uint8Array(await crypto.subtle.sign(algo, key, utf8(input)));
  return `${input}.${base64url(sig)}`;
}

/**
 * The APNs provider token. Apple wants it refreshed at most every 20 min
 * and accepts it for 60, so callers cache it ~50 min.
 * @param {{ keyPem: string, keyId: string, teamId: string }} cfg
 * @param {number} [nowSec]
 */
export async function apnsJwt(cfg, nowSec = Math.floor(Date.now() / 1000)) {
  const key = await importEs256Key(cfg.keyPem);
  return signJwt({ alg: "ES256", kid: cfg.keyId }, { iss: cfg.teamId, iat: nowSec }, key);
}

export const FCM_SCOPE = "https://www.googleapis.com/auth/firebase.messaging";
export const GOOGLE_TOKEN_URL = "https://oauth2.googleapis.com/token";

/**
 * @typedef {{ project_id: string, client_email: string, private_key: string, private_key_id?: string }} ServiceAccount
 */

/**
 * Parses FCM_SERVICE_ACCOUNT (the downloaded JSON).
 * @param {string | undefined} json
 * @returns {ServiceAccount}
 */
export function parseServiceAccount(json) {
  if (!json) throw new Error("FCM_SERVICE_ACCOUNT is not set");
  let sa;
  try {
    sa = JSON.parse(json);
  } catch {
    throw new Error("FCM_SERVICE_ACCOUNT is not JSON");
  }
  for (const f of ["project_id", "client_email", "private_key"]) {
    if (typeof sa?.[f] !== "string" || !sa[f]) throw new Error(`FCM_SERVICE_ACCOUNT has no ${f}`);
  }
  return sa;
}

/**
 * The signed assertion exchanged for an OAuth2 access token.
 * @param {ServiceAccount} sa
 * @param {number} [nowSec]
 */
export async function fcmAssertion(sa, nowSec = Math.floor(Date.now() / 1000)) {
  const key = await importRs256Key(sa.private_key);
  /** @type {Record<string, unknown>} */
  const header = { alg: "RS256", typ: "JWT" };
  if (sa.private_key_id) header.kid = sa.private_key_id;
  return signJwt(
    header,
    { iss: sa.client_email, scope: FCM_SCOPE, aud: GOOGLE_TOKEN_URL, iat: nowSec, exp: nowSec + 3600 },
    key,
  );
}

/** A single cached value with an expiry, tied to the config that made it. */
export class CachedValue {
  constructor() {
    /** @type {{ value: string, expiresAt: number, tag: string } | null} */
    this.entry = null;
  }
  /** @param {string} tag @param {number} [now] */
  get(tag, now = Date.now()) {
    const e = this.entry;
    return e && e.tag === tag && now < e.expiresAt ? e.value : null;
  }
  /** @param {string} tag @param {string} value @param {number} expiresAt */
  set(tag, value, expiresAt) {
    this.entry = { value, expiresAt, tag };
  }
  clear() {
    this.entry = null;
  }
}

// ------------------------------------------------------------ requests

/**
 * @param {{ token: string, kind: Kind, jwt: string, topic: string, sandbox: boolean }} a
 * @returns {{ url: string, init: RequestInit }}
 */
export function apnsRequest(a) {
  const host = a.sandbox ? "api.sandbox.push.apple.com" : "api.push.apple.com";
  return {
    url: `https://${host}/3/device/${encodeURIComponent(a.token)}`,
    init: {
      method: "POST",
      headers: {
        authorization: `bearer ${a.jwt}`,
        "apns-topic": a.topic,
        "apns-push-type": "alert",
        "apns-priority": "10",
        "apns-collapse-id": `fuji-${a.kind}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        aps: {
          alert: { title: "fuji", body: PING_TEXT[a.kind] },
          sound: "default",
          "thread-id": "fuji",
        },
      }),
    },
  };
}

/**
 * @param {{ token: string, kind: Kind, accessToken: string, projectId: string }} a
 * @returns {{ url: string, init: RequestInit }}
 */
export function fcmRequest(a) {
  return {
    url: `https://fcm.googleapis.com/v1/projects/${encodeURIComponent(a.projectId)}/messages:send`,
    init: {
      method: "POST",
      headers: {
        authorization: `Bearer ${a.accessToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        message: {
          token: a.token,
          notification: { title: "fuji", body: PING_TEXT[a.kind] },
          android: { priority: "high", collapse_key: `fuji-${a.kind}` },
        },
      }),
    },
  };
}

/**
 * True when an FCM error body says the token is gone for good.
 * @param {unknown} body
 */
export function fcmUnregistered(body) {
  const err = /** @type {any} */ (body)?.error;
  if (!err) return false;
  if (err.status === "UNREGISTERED") return true;
  return Array.isArray(err.details) && err.details.some((/** @type {any} */ d) => d?.errorCode === "UNREGISTERED");
}
