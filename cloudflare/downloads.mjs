// The finished apps, for people with the role: doc/design/releases.md, "The
// download page". The bucket holds latest.json, which names the newest version,
// and each file as SHA-256, "-" and its name.
import { base64url, same } from "./bytes.mjs";

const cookieName = "__Host-lalia-download";
const halfDay = 43_200;

// Says only until when it holds, not who signed in.
async function seal(env, ends) {
  const key = await crypto.subtle.importKey("raw", Uint8Array.fromHex(env.MEMBER_KEY),
    { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const data = new TextEncoder().encode(`lalia/download/v1\n${env.NETWORK_ID}\n${ends}\n`);
  return base64url(new Uint8Array(await crypto.subtle.sign("HMAC", key, data)));
}

async function ticket(env) {
  const ends = Math.floor(Date.now() / 1000) + halfDay;
  return `${ends}.${await seal(env, ends)}`;
}

export async function pass(env) {
  return `${cookieName}=${await ticket(env)}; Path=/; Max-Age=${halfDay}; Secure; HttpOnly; SameSite=Lax`;
}

// Only after the rules have accepted a read. Even a broken bucket must
// never keep a device from learning who has left the network.
export async function updates(env) {
  try {
    const object = await env.RELEASES.get("release.txt");
    if (object && object.size > 65536) {
      await object.body.cancel();
      return {};
    }
    const release = object && new Uint8Array(await object.arrayBuffer()).toBase64();
    return { pass: await ticket(env), ...object && { release } };
  } catch {
    return {};
  }
}

export async function passed(request, env) {
  const authorization = request.headers.get("Authorization");
  const value = authorization !== null ? /^Lalia (.+)$/.exec(authorization)?.[1] : request.headers.get("Cookie")?.split("; ")
    .find(part => part.startsWith(`${cookieName}=`))?.slice(cookieName.length + 1) ?? "";
  const [, ends, mac] = /^(\d{1,12})\.([\w-]{43})$/.exec(value) ?? [];
  return Boolean(ends) && Number(ends) * 1000 > Date.now() && same(mac, await seal(env, ends));
}

const escape = text => String(text).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const size = bytes => `${Math.max(1, Math.round(bytes / 1e6))} MB`;

// The newest version as HTML, or null before the first one.
export async function newest(env) {
  const latest = await (await env.RELEASES.get("latest.json"))?.json();
  if (!latest) return null;
  const files = latest.files.map(({ system, name, size: bytes, sha256, how }) => `<section><h2>${escape(system)}</h2>
<p><a class="get" href="/download/${sha256}/${encodeURIComponent(name)}">${escape(name)}</a> ${size(bytes)}</p>
<p>${escape(how)}</p><p class="sum">SHA-256 ${escape(sha256)}</p></section>`).join("\n");
  return `</p><h2>Version ${escape(latest.version)}</h2>${files}<h2>What is new</h2><pre>${escape(latest.news)}</pre><p>`;
}

// One file, or the part of it that a browser still lacks. Null if there is none.
export async function file(request, env, path, security) {
  const [, sha256, name] = /^\/download\/([0-9a-f]{64})\/([\w.-]{1,100})$/.exec(path) ?? [];
  if (!sha256) return null;
  const wanted = /^bytes=(\d+)-(\d*)$/.exec(request.headers.get("Range"));
  const key = `${sha256}-${name}`;
  const head = wanted && await env.RELEASES.head(key);
  const from = Number(wanted?.[1]);
  const to = head ? Math.min(Number(wanted[2] || head.size - 1), head.size - 1) : 0;
  const part = head && from <= to ? { offset: from, length: to - from + 1 } : undefined;
  const object = await env.RELEASES.get(key, { range: part });
  if (!object) return null;
  return new Response(object.body, { status: part ? 206 : 200, headers: {
    ...security,
    "Accept-Ranges": "bytes",
    "Cache-Control": "private, no-cache",
    "Content-Disposition": `attachment; filename="${name}"`,
    "Content-Length": String(part?.length ?? object.size),
    "Content-Type": "application/octet-stream",
    ...part && { "Content-Range": `bytes ${from}-${to}/${object.size}` },
    ETag: object.httpEtag,
  } });
}
