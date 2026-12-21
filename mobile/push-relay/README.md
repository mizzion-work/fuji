# fuji push relay

A tiny, stateless Cloudflare Worker that lets fuji on your Mac send
"something needs you" pings to your phone. The Mac never holds Apple or
Google push credentials; this Worker does.

## What it sees, and what it doesn't

- **Sees:** your phone's push token (only inside an encrypted handle), the
  platform (iOS or Android), and one of three kinds: `needs_input`,
  `in_review` or `agent_done`.
- **Never sees:** repo names, branch or worktree names, titles, code, or
  anything else about your work. The Mac sends only `{handle, kind}`.
- **Sends:** exactly one of three texts, titled "fuji":
  "An agent needs your answer", "Work is ready for review" or "An agent
  finished".
- **Stores:** nothing. No KV, no D1. The handle is the token and platform
  sealed with AES-256-GCM under `HANDLE_KEY`, so the Worker can open it
  again without a database. Rotating `HANDLE_KEY` invalidates every handle
  (phones must register again).

## API

| Request | Body | Response |
| --- | --- | --- |
| `POST /v1/register` | `{"platform":"ios"\|"android","token":"…"}` | `200 {"handle":"…"}` |
| `POST /v1/ping` | `{"handle":"…","kind":"needs_input"\|"in_review"\|"agent_done"}` | `202` |
| `GET /` | | `fuji push relay` |

Errors: `400` bad input or bad handle, `410` the device token is dead
(register again), `413` body over 8 KB, `415` not JSON, `429` more than one
ping per device per 15 s, `502` Apple/Google refused, `503` that platform's
credentials aren't set.

## Secrets

Run these from this folder. Each prompts for the value.

```sh
# Handle encryption key (base64 of 32 random bytes)
openssl rand -base64 32 | npx wrangler secret put HANDLE_KEY

# iOS (APNs token auth)
npx wrangler secret put APNS_KEY        < AuthKey_XXXXXXXXXX.p8   # the .p8 file, PKCS#8 PEM
npx wrangler secret put APNS_KEY_ID     # 10-character Key ID of that .p8
npx wrangler secret put APNS_TEAM_ID    # your Apple Developer Team ID
npx wrangler secret put APNS_TOPIC      # the iOS app's bundle id
npx wrangler secret put APNS_ENV        # "production", or "sandbox" for development builds

# Android (FCM HTTP v1)
npx wrangler secret put FCM_SERVICE_ACCOUNT < service-account.json  # Firebase service-account JSON
```

Set only the platforms you use; the other one answers `503`. Keep the `.p8`
and service-account JSON out of git.

## Deploy

```sh
npm install
npm run check      # type-check + tests
npm run deploy     # wrangler deploy → https://fuji-push.<your-subdomain>.workers.dev
```

Then point the phone app's **relay URL** setting at the deployed URL
(https only). The phone registers its token there and hands the handle to
fuji on the Mac, which pings the same URL.

Local dev: put the secrets in `.dev.vars` (git-ignored) and run `npm run dev`.

## Layout

- `src/core.js` – handle sealing, JWT signing, PEM parsing, validation,
  rate limiter (plain JS + JSDoc, no dependencies).
- `src/index.ts` – the Worker: routing, APNs and FCM calls, token caches.
- `test/` – `node --test` (core directly; the Worker with `fetch` stubbed).
