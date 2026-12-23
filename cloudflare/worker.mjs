import { handle, json, rejectDeviceRequest } from "./http.mjs";
import { Registry } from "./registration.mjs";
import { isId } from "./proof.mjs";
import { registry } from "./registry-client.mjs";
import { relayRoute } from "./recovery-enrollment.mjs";

async function registration(env, ctx, endpoint) {
  if (env.RECOVERY_SERVICE) {
    if (!isId(env.RECOVERY_SERVICE) || !ctx.exports?.Recovery) return json(503, false);
    const route = await relayRoute(env.AUTH_DB, env.RECOVERY_SERVICE, endpoint);
    if (route === false) return json(403, false);
    if (route) {
      const { observers = [], ...owner } = route;
      const { network, account, link } = owner;
      // An unavailable object cannot overrule a live denial elsewhere.
      const check = async (id, path, body) => {
        if (!isId(id)) return null;
        try {
          const object = ctx.exports.Recovery.getByName(`${env.PUBLIC_ORIGIN}:${network}:${id}`);
          const reply = await object.fetch(new Request(`${env.PUBLIC_ORIGIN}/internal/${path}`, {
            method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
          }));
          const value = await reply.text();
          if (reply.status === 200 && value === "true") return true;
          if (reply.status === 403 && value === "false") return false;
        } catch {
          // Consult the remaining authorities before reporting an outage.
        }
        return null;
      };
      const decision = await check(account, "relay", owner);
      if (decision === false) return json(403, false);
      let unavailable = decision === null;
      for (const observer of observers) {
        const clear = await check(observer, "relay-removal", { network, account: observer, target: account, link });
        if (clear === false) return json(403, false);
        if (clear === null) unavailable = true;
      }
      return unavailable ? json(503, false) : json(200, true);
    }
  }
  return registry(ctx, env.PUBLIC_ORIGIN, "relay", { endpoint });
}

// Iroh authenticates the endpoint; the independent bearer authenticates
// the relay to us. Only its SHA-256 digest belongs in Worker configuration.
export async function relayAccess(request, env, ctx) {
  const endpoint = request.headers.get("X-Iroh-Endpoint-Id");
  const token = request.headers.get("Authorization")?.match(/^Bearer ([0-9a-f]{64})$/)?.[1];
  const denied = () => json(403, false);
  if (request.method !== "POST" || request.url !== `${env.PUBLIC_ORIGIN}/relay-auth`
      || !request.url.startsWith("https://") || request.headers.has("Origin")
      || request.headers.has("Cookie") || !isId(endpoint) || !token || !isId(env.RELAY_TOKEN_SHA256)) {
    return denied();
  }
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(token));
  if (new Uint8Array(hash).toHex() !== env.RELAY_TOKEN_SHA256) return denied();
  if (request.body) {
    for await (const chunk of request.body) if (chunk.length) return denied();
  }
  const result = await registration(env, ctx, endpoint);
  // A registry outage must not evict a previously authorized endpoint.
  const body = await result.text();
  const allowed = result.status === 200 && body === "true";
  if (!allowed && !(result.status === 403 && body === "false")) return json(503, false);
  const reply = json(result.status, allowed);
  reply.headers.set("X-Lalia-Endpoint", endpoint);
  return reply;
}

export class Registration {
  constructor(ctx, env) {
    this.env = env;
    this.registry = new Registry(ctx.storage);
  }

  fetch(request) {
    return handle(request, this.env, this.registry);
  }

  alarm() {
    return this.registry.alarm(Date.now());
  }
}

export default {
  async fetch(request, env, ctx) {
    const response = rejectDeviceRequest(request, env);
    if (response) return response;
    try {
      return await ctx.exports.Registration.getByName(env.PUBLIC_ORIGIN).fetch(request);
    } catch {
      return json(503, { error: "unavailable" });
    }
  },
};
