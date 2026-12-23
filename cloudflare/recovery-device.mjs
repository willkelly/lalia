// Browser-independent recovery traffic. No login or operation that
// changes a code belongs here. Keep account identifiers out of URLs.
import { json, readJson } from "./http.mjs";
import { isId } from "./proof.mjs";
import { MoreRecoveryChecks } from "./recovery-wasm.mjs";

export async function recoveryDevice(request, authorityFor, now = Date.now) {
  const url = new URL(request.url);
  const invalid = () => json(400, { error: "invalid_request" });
  if (request.method !== "POST" || url.protocol !== "https:" || url.pathname !== "/recovery/device"
      || url.search || ["Origin", "Cookie", "Authorization"].some(name => request.headers.has(name))) {
    return invalid();
  }
  const body = await readJson(request, 11 * 1024 * 1024).catch(() => null);
  const { kind, network, account, proof, read, authorization, operation } = body ?? {};
  if (!isId(network) || !isId(account)) return invalid();
  const fields = Object.keys(body).length;
  const scope = { network, account };
  const denied = () => json(403, { error: "unavailable" });
  try {
    if (kind === "advance" && fields === (authorization ? 5 : 4) && proof && typeof proof === "object") {
      return json(200, await authorityFor(scope).advanceStep(scope, proof, { authorization, now: now() }));
    }
    if (kind === "advance_challenge" && fields === 3) {
      return json(200, await authorityFor(scope).advanceChallenge(now()));
    }
    if (kind === "owner_heads" && fields === 4 && body.report?.network === network
        && body.report.account === account) {
      return json(200, await authorityFor(scope).observeHeads(body.report, now()));
    }
    if (kind === "status_challenge" && fields === 3) {
      return json(200, await authorityFor(scope).statusChallenge(now()));
    }
    if (kind === "cancel_code" && fields === 4) {
      if (operation?.kind !== "cancel" || operation.by !== "old_code"
          || operation.request?.network !== network || operation.request.account !== account) return invalid();
      const receipt = await authorityFor(scope).apply(operation, null, { now: now() });
      if (!receipt) return denied();
      const { row, signature } = receipt;
      return json(200, { row, signature });
    }
    if (fields !== 4 || read?.network !== network || read.account !== account) return invalid();
    if (kind === "signed_status") {
      const status = await authorityFor(scope).signedStatus(read, now());
      return status ? json(200, status) : denied();
    }
    if (kind === "watch" || kind === "watch_directory") {
      const authority = authorityFor(scope);
      const stream = kind === "watch"
        ? await authority.watchStatus(read, now())
        : await authority.watchDirectory(read, now());
      if (!stream) return denied();
      return new Response(stream, { headers: {
        "Content-Type": "application/x-ndjson", "Cache-Control": "no-store, no-transform",
        "X-Content-Type-Options": "nosniff",
      } });
    }
    return invalid();
  } catch (error) {
    if (error instanceof MoreRecoveryChecks) return json(409, { error: "advance_required" });
    throw error;
  }
}
