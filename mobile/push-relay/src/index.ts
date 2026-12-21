// fuji push relay: a stateless Cloudflare Worker that turns an opaque handle
// and a kind into a content-free APNs / FCM notification. It never sees repo
// names, titles or code; the only text it sends is in core.js PING_TEXT.

import {
  BodyError,
  CachedValue,
  GOOGLE_TOKEN_URL,
  RateLimiter,
  apnsJwt,
  apnsRequest,
  fcmAssertion,
  fcmRequest,
  fcmUnregistered,
  importHandleKey,
  openHandle,
  parseServiceAccount,
  readJsonBody,
  sealHandle,
  targetKey,
  validatePing,
  validateRegister,
} from "./core.js";

export interface Env {
  HANDLE_KEY?: string;
  APNS_KEY?: string;
  APNS_KEY_ID?: string;
  APNS_TEAM_ID?: string;
  APNS_TOPIC?: string;
  APNS_ENV?: string;
  FCM_SERVICE_ACCOUNT?: string;
}

type Kind = "needs_input" | "in_review" | "agent_done";

const PING_GAP_MS = 15_000;
const LIMITER_SIZE = 10_000;
const APNS_JWT_TTL_MS = 50 * 60_000;
const FCM_EARLY_MS = 5 * 60_000;

// Module scope lives as long as the isolate: caches and the limiter only.
const limiter = new RateLimiter(PING_GAP_MS, LIMITER_SIZE);
const apnsToken = new CachedValue();
const fcmToken = new CachedValue();
let handleKey: { b64: string; key: Promise<CryptoKey> } | null = null;

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
  });
}

const empty = (status: number) => new Response(null, { status, headers: { "cache-control": "no-store" } });

function getHandleKey(env: Env): Promise<CryptoKey> {
  const b64 = env.HANDLE_KEY ?? "";
  if (!handleKey || handleKey.b64 !== b64) {
    const key = importHandleKey(b64);
    key.catch(() => {
      handleKey = null;
    });
    handleKey = { b64, key };
  }
  return handleKey.key;
}

async function register(request: Request, env: Env): Promise<Response> {
  const body = await readJsonBody(request);
  const v = validateRegister(body);
  if (!v.ok) return json(400, { error: v.error });
  let key: CryptoKey;
  try {
    key = await getHandleKey(env);
  } catch {
    return json(503, { error: "relay is not configured" });
  }
  return json(200, { handle: await sealHandle(key, v.value) });
}

async function ping(request: Request, env: Env): Promise<Response> {
  const body = await readJsonBody(request);
  const v = validatePing(body);
  if (!v.ok) return json(400, { error: v.error });
  let key: CryptoKey;
  try {
    key = await getHandleKey(env);
  } catch {
    return json(503, { error: "relay is not configured" });
  }
  const target = await openHandle(key, v.value.handle);
  if (!target) return empty(400);
  if (!limiter.allow(await targetKey(target))) return json(429, { error: "too many pings" });
  return target.platform === "ios"
    ? sendApns(env, target.token, v.value.kind)
    : sendFcm(env, target.token, v.value.kind);
}

// ------------------------------------------------------------ APNs

async function sendApns(env: Env, token: string, kind: Kind): Promise<Response> {
  const { APNS_KEY, APNS_KEY_ID, APNS_TEAM_ID, APNS_TOPIC } = env;
  if (!APNS_KEY || !APNS_KEY_ID || !APNS_TEAM_ID || !APNS_TOPIC) {
    return json(503, { error: "ios push is not configured" });
  }
  const tag = `${APNS_KEY_ID}|${APNS_TEAM_ID}|${APNS_KEY}`;
  let jwt = apnsToken.get(tag);
  if (!jwt) {
    try {
      jwt = await apnsJwt({ keyPem: APNS_KEY, keyId: APNS_KEY_ID, teamId: APNS_TEAM_ID });
    } catch (e) {
      console.error("apns key:", (e as Error).message);
      return json(503, { error: "ios push is not configured" });
    }
    apnsToken.set(tag, jwt, Date.now() + APNS_JWT_TTL_MS);
  }
  const req = apnsRequest({ token, kind, jwt, topic: APNS_TOPIC, sandbox: env.APNS_ENV === "sandbox" });
  let res: Response;
  try {
    res = await fetch(req.url, req.init);
  } catch (e) {
    console.error("apns fetch:", (e as Error).message);
    return json(502, { error: "push failed" });
  }
  if (res.ok) return empty(202);
  const reason = await res.json().then((b: any) => String(b?.reason ?? ""), () => "");
  if (res.status === 410) return json(410, { error: "handle is no longer valid" });
  if (res.status === 403 && reason === "ExpiredProviderToken") apnsToken.clear();
  console.error("apns:", res.status, reason);
  return json(502, { error: "push failed" });
}

// ------------------------------------------------------------ FCM

async function fcmAccessToken(env: Env): Promise<{ token: string; projectId: string } | null> {
  const sa = parseServiceAccount(env.FCM_SERVICE_ACCOUNT);
  const tag = `${sa.client_email}|${sa.private_key_id ?? ""}|${sa.project_id}`;
  const cached = fcmToken.get(tag);
  if (cached) return { token: cached, projectId: sa.project_id };
  const assertion = await fcmAssertion(sa);
  const res = await fetch(GOOGLE_TOKEN_URL, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
      assertion,
    }).toString(),
  });
  if (!res.ok) {
    console.error("google token:", res.status);
    return null;
  }
  const body = (await res.json()) as { access_token?: string; expires_in?: number };
  if (!body.access_token) return null;
  const ttlMs = (body.expires_in ?? 3600) * 1000;
  fcmToken.set(tag, body.access_token, Date.now() + Math.max(0, ttlMs - FCM_EARLY_MS));
  return { token: body.access_token, projectId: sa.project_id };
}

async function sendFcm(env: Env, token: string, kind: Kind): Promise<Response> {
  if (!env.FCM_SERVICE_ACCOUNT) return json(503, { error: "android push is not configured" });
  let auth: { token: string; projectId: string } | null;
  try {
    auth = await fcmAccessToken(env);
  } catch (e) {
    console.error("fcm credentials:", (e as Error).message);
    return json(503, { error: "android push is not configured" });
  }
  if (!auth) return json(502, { error: "push failed" });
  const req = fcmRequest({ token, kind, accessToken: auth.token, projectId: auth.projectId });
  let res: Response;
  try {
    res = await fetch(req.url, req.init);
  } catch (e) {
    console.error("fcm fetch:", (e as Error).message);
    return json(502, { error: "push failed" });
  }
  if (res.ok) return empty(202);
  const body = await res.json().catch(() => null);
  if (fcmUnregistered(body)) return json(410, { error: "handle is no longer valid" });
  if (res.status === 401) fcmToken.clear();
  console.error("fcm:", res.status);
  return json(502, { error: "push failed" });
}

// ------------------------------------------------------------ router

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const { pathname } = new URL(request.url);
    try {
      if (pathname === "/" && (request.method === "GET" || request.method === "HEAD")) {
        return new Response("fuji push relay", { headers: { "content-type": "text/plain; charset=utf-8" } });
      }
      if (request.method === "POST" && pathname === "/v1/register") return await register(request, env);
      if (request.method === "POST" && pathname === "/v1/ping") return await ping(request, env);
      return empty(404);
    } catch (e) {
      if (e instanceof BodyError) return json(e.status, { error: e.message });
      console.error("relay:", (e as Error).message);
      return json(500, { error: "internal error" });
    }
  },
};
