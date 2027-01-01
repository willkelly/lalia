// auth.wilk.dev: who may join the network, and the signature under its roster.
// The tables are in doc/design/membership.md, section 2. The rules are Rust,
// run by network.mjs; this is the way in.
import { env } from "cloudflare:workers";
import { base64url, digest, hex, same } from "./bytes.mjs";
import { authorizeURL, visitor } from "./discord.mjs";
import { file, newest, pass, passed, updates } from "./downloads.mjs";
import { limited } from "./limit.mjs";
import notices from "./notices.mjs";

export { Network } from "./network.mjs";

// The sign-in that this browser began, for the app and for the download page.
// Each has its own, so that neither ends the other.
const join = "__Host-lalia-join";
const visit = "__Host-lalia-visit";
const callback = "/api/auth/callback/discord";
const word = /^[\w-]{43}$/;
// A roster has at most 256 KiB, and travels as base64 inside JSON.
const largest = 400_000;

const security = {
  "Cache-Control": "no-store",
  "Content-Security-Policy": "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
  "Referrer-Policy": "no-referrer",
  "Strict-Transport-Security": "max-age=31536000",
  "X-Content-Type-Options": "nosniff",
};
const json = (status, body, extra) => Response.json(body, { status, headers: { ...security, ...extra } });
const source = "https://github.com/willkelly/lalia";
const page = (status, text, extra) => new Response(`<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>Lalia</title><h1>Lalia</h1><p>${text}</p>
<p><small>Free software under the GNU Affero General Public License, version 3 or later. Source: <a href="${source}">${source}</a>\
${env.SOURCE_COMMIT ? `, built from ${env.SOURCE_COMMIT}` : ""}. <a href="/notices">Parts by others</a></small></p></html>`,
{ status, headers: { ...security, "Content-Type": "text/html; charset=utf-8", ...extra } });
// The one page with a style of its own. Its policy names exactly this style.
const style = `body{max-width:44rem;margin:2rem auto;padding:0 1rem;font:1rem/1.5 system-ui,sans-serif;color-scheme:light dark}
section{margin:1rem 0;padding:.25rem 1rem;border:1px solid #8888;border-radius:.5rem}h2{font-size:1.2rem}
pre{white-space:pre-wrap;font:inherit}.get{font-weight:600}.sum{font-size:.75rem;opacity:.7;overflow-wrap:anywhere}`;
const downloads = async (status, text, extra) => page(status, `<style>${style}</style>${text}`, {
  "Content-Security-Policy": security["Content-Security-Policy"].replace(";", `; style-src 'sha256-${(await digest(style)).toBase64()}';`),
  ...extra });
const redirect = (to, cookie) => new Response(null, { status: 302, headers: { ...security, Location: to, "Set-Cookie": cookie } });
const setCookie = (name, value, age) => `${name}=${value}; Path=/; Max-Age=${age}; Secure; HttpOnly; SameSite=Lax`;
// What this browser began under that name, if Discord answers exactly that.
async function begun(name, request, url) {
  const value = request.headers.get("Cookie")?.split("; ").find(part => part.startsWith(`${name}=`))?.slice(name.length + 1);
  return value && same(url.searchParams.get("state") ?? "", base64url(await digest(value))) ? value : null;
}
const random = () => base64url(crypto.getRandomValues(new Uint8Array(32)));
const network = (env, ctx) => ctx.exports.Network.getByName(env.NETWORK_ID);

// What the app sent to /join, or null. Checked again when it is back.
function started([port, state, challenge]) {
  return /^[1-9]\d{3,4}$/.test(port) && Number(port) < 65536 && word.test(state) && word.test(challenge)
    ? { port, state, challenge } : null;
}

async function begin(url, env) {
  const values = ["port", "state", "challenge"].map(key => url.searchParams.get(key));
  if (!started(values)) return page(400, "Start signing in from Lalia.");
  return toDiscord(env, join, [...values, random()].join("."));
}

async function toDiscord(env, name, value) {
  const state = base64url(await digest(value));
  return redirect(authorizeURL(env, env.PUBLIC_ORIGIN + callback, state), setCookie(name, value, 600));
}

// For the download page only a browser signs in, and no app waits for it.
async function finishDownload(url, env, ctx) {
  const answer = (status, text) => downloads(status, text, { "Set-Cookie": setCookie(visit, "", 0) });
  const again = `<a href="/download/sign-in">Sign in again</a>`;
  if (url.searchParams.get("error") === "access_denied") return answer(403, `You did not sign in. ${again}`);
  const person = await visitor(env, env.PUBLIC_ORIGIN + callback, url.searchParams.get("code") ?? "");
  if (!person) return answer(503, `Discord gave no answer. ${again}`);
  if (!await network(env, ctx).admits(person)) {
    return answer(403, "Lalia is only for people with its role on our Discord server. Ask whoever invited you.");
  }
  const reply = redirect("/download", setCookie(visit, "", 0));
  reply.headers.append("Set-Cookie", await pass(env));
  return reply;
}

async function download(request, url, env) {
  if (!await passed(request, env)) {
    return downloads(url.pathname === "/download" ? 200 : 403,
      `Lalia is a chat between friends. <a href="/download/sign-in">Sign in with Discord</a> to download it.`);
  }
  if (url.pathname === "/download") return downloads(200, await newest(env) ?? "There is no version here yet.");
  return await file(request, env, url.pathname, security)
    ?? downloads(404, `This file is not here. <a href="/download">See the newest version</a>`);
}

async function finish(request, url, env, ctx) {
  if (await begun(visit, request, url)) return finishDownload(url, env, ctx);
  const app = started((await begun(join, request, url) ?? "").split("."));
  if (!app) return page(400, `This sign-in has expired. Start it again in Lalia, or on <a href="/download">the download page</a>.`);
  // Always to this machine, whatever was asked for.
  const back = answer => redirect(`http://127.0.0.1:${app.port}/lalia?${new URLSearchParams({ state: app.state, ...answer })}`,
    setCookie(join, "", 0));
  if (url.searchParams.get("error") === "access_denied") return back({ error: "cancelled" });
  const person = await visitor(env, env.PUBLIC_ORIGIN + callback, url.searchParams.get("code") ?? "");
  if (!person) return back({ error: "unavailable" });
  const code = random();
  const refused = await network(env, ctx).login(hex(await digest(code)), app.challenge, person);
  return back(refused ? { error: refused } : { code });
}

// The JSON object in the body, or null. Never reads more than the largest.
async function read(request) {
  if (request.headers.get("Content-Type") !== "application/json" || !request.body) return null;
  const parts = [];
  let size = 0;
  for await (const part of request.body) {
    size += part.length;
    if (size > largest) return null;
    parts.push(part);
  }
  try {
    const value = JSON.parse(await new Blob(parts).text());
    return typeof value === "object" ? value : null;
  } catch {
    return null;
  }
}

function bytes(text) {
  try {
    return Uint8Array.fromBase64(text);
  } catch {
    return null;
  }
}

async function ask(kind, request, env, ctx) {
  // Only the app asks here. A browser would send one of these.
  if (request.headers.has("Origin") || request.headers.has("Cookie")) return json(403, { error: "wrong_origin" });
  const input = await read(request);
  const login = kind === "ask" || kind === "join";
  const message = kind === "ask" ? new Uint8Array() : bytes(input?.request);
  if (!input || !message || (login && !(word.test(input.code) && word.test(input.secret)))) {
    return json(400, { error: "invalid_request" });
  }
  const code = login ? { id: hex(await digest(input.code)), challenge: base64url(await digest(input.secret)) } : null;
  const answer = await network(env, ctx).ask(kind, code, message);
  if (kind === "read" && !answer.refused && answer.roster) Object.assign(answer, await updates(env));
  return json(200, answer);
}

// The question and both answers have the form that the relays know.
async function relay(request, env, ctx) {
  const device = request.headers.get("X-Iroh-Endpoint-Id");
  const token = /^Bearer ([0-9a-f]{64})$/.exec(request.headers.get("Authorization"))?.[1];
  if (!/^[0-9a-f]{64}$/.test(device) || !token || !same(hex(await digest(token)), env.RELAY_TOKEN_SHA256)) {
    return json(403, false);
  }
  const listed = await network(env, ctx).listed(device);
  return json(listed ? 200 : 403, listed, { "X-Lalia-Endpoint": device });
}

async function route(request, env, ctx) {
  const url = new URL(request.url);
  if (url.origin !== env.PUBLIC_ORIGIN) return json(403, { error: "wrong_origin" });
  const action = `${request.method} ${url.pathname}`;
  if (action === "POST /relay-auth") return relay(request, env, ctx);
  if (await limited(request, env)) {
    const wait = { "Retry-After": "10" };
    return request.method === "GET" ? page(429, "Too many requests. Wait a moment, then start again in Lalia.", wait)
      : json(429, { error: "rate_limited" }, wait);
  }
  if (/^GET \/download(\/[0-9a-f]{64}\/.*)?$/.test(action)) return download(request, url, env);
  switch (action) {
    case "GET /": return page(200, "Lalia is a chat between friends. Start signing in from the app.");
    case "GET /notices": return new Response(notices, { headers: { ...security, "Content-Type": "text/plain; charset=utf-8" } });
    case "GET /join": return begin(url, env);
    case "GET /download/sign-in": return toDiscord(env, visit, random());
    case `GET ${callback}`: return finish(request, url, env, ctx);
    case "POST /network/ask":
    case "POST /network/join":
    case "POST /network/change":
    case "POST /network/read": return ask(url.pathname.slice("/network/".length), request, env, ctx);
    default: return json(404, { error: "not_found" });
  }
}

export default {
  async fetch(request, env, ctx) {
    try {
      return await route(request, env, ctx);
    } catch {
      // Without the reason: it could hold a code or a name.
      console.error("The service could not answer");
      return request.method === "GET" ? page(503, "Lalia cannot answer now. Try again later.")
        : json(503, { error: "unavailable" });
    }
  },
};
