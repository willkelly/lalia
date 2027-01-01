// A Cloudflare account in memory, as far as `cf` and deploy.mjs talk to it,
// with the old service live. An upload changes it like the real one: a secret
// stays only if the upload says so, and a class goes only if it says so. It has
// a thread of its own, since deploy.mjs waits for each command. A test looks at
// it and changes it through /state.
import { createServer } from "node:http";
import { isMainThread, parentPort, Worker } from "node:worker_threads";

const uuid = n => `${String(n).padStart(8, "0")}-1111-4111-8111-111111111111`;
const hex = n => String(n).repeat(32);
const worker = "lalia-registration";
const texts = {
  PUBLIC_ORIGIN: "https://auth.example.org", RELAY_TOKEN_SHA256: "ab".repeat(32), DISCORD_CLIENT_ID: "123456789012345678",
  DISCORD_GUILD_ID: "223456789012345678", DISCORD_ROLE_ID: "323456789012345678",
};

class Account {
  number = 41;
  deployment = 9;
  from = "cf";
  texts = { ...texts };
  secrets = { DISCORD_CLIENT_SECRET: "old one", BETTER_AUTH_SECRET: "old one", RECOVERY_SIGNING_KEY: "old one" };
  classes = ["Registration", "Recovery"];
  bindsDatabase = true;
  buckets = [];
  database = true;
  others = [];
  // Requests that change something, and those that fail: "METHOD end of path".
  changes = [];
  failing = null;
  // Requests whose connection closes without an answer, and whether they
  // were carried out before that. `actions` are all requests that change.
  lost = null;
  carriedOut = false;
  actions = [];

  serve(request, body) {
    const { pathname } = new URL(request.url, "http://x");
    if (pathname === "/state") {
      if (request.method === "PUT") Object.assign(this, JSON.parse(body));
      return { status: 200, reply: this };
    }
    const action = `${request.method} ${pathname.replace(/^.*\/accounts\/[0-9a-f]+/, "")}`;
    if (!action.startsWith("GET ")) this.actions.push(action);
    if (this.lost && action.includes(this.lost)) {
      if (this.carriedOut) this.answer(action, body);
      return null;
    }
    const fails = this.failing && action.includes(this.failing);
    const result = fails ? undefined : this.answer(action, body);
    const rows = Array.isArray(result) ? result : result?.deployments;
    return { status: fails ? 500 : result === undefined ? 404 : 200, reply: {
      success: result !== undefined, messages: [], result: result ?? null,
      errors: result === undefined ? [{ code: 10007, message: `synthetic: ${action}` }] : [],
      ...rows && { result_info: { page: 1, per_page: 100, count: rows.length, total_count: rows.length } } } };
  }

  bindings() {
    return [...Object.entries(this.texts).map(([name, text]) => ({ name, type: "plain_text", text })),
      ...Object.keys(this.secrets).map(name => ({ name, type: "secret_text" })),
      ...this.bindsDatabase ? [{ name: "AUTH_DB", type: "d1", id: uuid(3), database_id: uuid(3) }] : [], ...this.buckets];
  }

  answer(action, body) {
    if (!action.startsWith("GET ")) this.changes.push(action.replace(/^(\w+) .*\/(?=[^/]+\/[^/]+$)/, "$1 "));
    const script = `/workers/scripts/${worker}`;
    const environment = `/workers/services/${worker}/environments/production`;
    const secret = action.startsWith(`DELETE ${script}/secrets/`) && action.split("/").pop();
    if (secret) {
      if (!(secret in this.secrets)) return undefined;
      this.number++;
      delete this.secrets[secret];
      return {};
    }
    if (action.startsWith("GET /workers/scripts/") && action.endsWith("/deployments")) {
      const version = action.includes(worker) ? this.number : 7;
      return { deployments: [{ id: uuid(this.deployment), created_on: "2026-12-18T10:00:00Z", versions: [{ version_id: uuid(version), percentage: 100 }] }] };
    }
    switch (action) {
      case `GET ${environment}/bindings`: return this.bindings();
      case `GET ${environment}/routes`: return [];
      case `GET ${environment}/subdomain`: return { enabled: false, previews_enabled: false };
      case `GET ${environment}`: return { script: { id: worker, compatibility_date: "2026-09-01", tags: [],
        observability: { redact_query_string: true, logs: { enabled: true, invocation_logs: false }, traces: { enabled: false } } } };
      case `GET ${script}/schedules`: return { schedules: [] };
      case "GET /workers/domains/records": return [{ hostname: "auth.example.org" }];
      case `GET /workers/services/${worker}`:
        return { id: worker, default_environment: { environment: "production", script: { id: worker, tag: "t", last_deployed_from: this.from, tags: [] } } };
      case `GET ${script}/secrets`: return Object.keys(this.secrets).map(name => ({ name, type: "secret_text" }));
      case `GET ${script}/settings`: return { bindings: this.bindings() };
      case `GET ${script}/versions/${uuid(this.number)}`:
      case `GET /workers/workers/${worker}/versions/${uuid(this.number)}`:
        return { id: uuid(this.number), number: this.number, created_on: "2026-12-18T09:59:00Z", bindings: this.bindings() };
      case `GET /workers/scripts/blog/versions/${uuid(7)}`:
      case `GET /workers/workers/blog/versions/${uuid(7)}`:
        return { id: uuid(7), number: 7, created_on: "2026-12-18T09:59:00Z", bindings: [{ name: "DB", type: "d1", id: uuid(3), database_id: uuid(3) }] };
      case "GET /workers/workers": return [worker, ...this.others].map((name, i) => ({ id: hex(i + 1), name }));
      case `GET /workers/workers/${worker}`:
        return { id: hex(1), name: worker, subdomain: { enabled: false }, references: { domains: [{ hostname: "auth.example.org" }],
          durable_objects: [], queues: [], workers: [], dispatch_namespace_outbounds: [] } };
      case "GET /workers/durable_objects/namespaces": return this.classes.map((c, i) => ({ id: hex(i + 3), name: c, class: c, script: worker }));
      case "GET /d1/database": return this.database ? [{ uuid: uuid(3), name: "lalia-accounts" }] : [];
      case `GET /d1/database/${uuid(3)}`: return this.database ? { uuid: uuid(3), name: "lalia-accounts" } : undefined;
      case `DELETE /d1/database/${uuid(3)}`: this.database = false; return {};
      case "GET /pages/projects": return [];
      case "GET /r2/buckets/lalia-releases": return { name: "lalia-releases" };
      case `PUT ${script}`: return this.upload(JSON.parse(/name="metadata"[^{]*(\{[\s\S]*?\})\r\n--/.exec(body.toString("latin1"))[1]));
      case `POST ${script}/subdomain`: return { enabled: false, previews_enabled: false };
      case `POST ${script}/domains/changeset`: return { added: [], removed: [], updated: [], conflicting: [] };
      case `PUT ${script}/domains/records`: return [];
      default: return undefined;
    }
  }

  upload({ bindings, exports, keep_bindings: keep = [] }) {
    const of = type => bindings.filter(b => b.type === type);
    // The real one refuses an upload that forgets a class or a secret.
    if (this.classes.some(c => !exports[c]) || of("inherit").some(b => !(b.name in this.secrets))) return undefined;
    this.number++;
    this.texts = Object.fromEntries(of("plain_text").map(b => [b.name, b.text]));
    if (!keep.includes("secret_text")) {
      this.secrets = Object.fromEntries(of("inherit").map(b => [b.name, this.secrets[b.name]]));
    }
    of("secret_text").forEach(b => { this.secrets[b.name] = b.text; });
    this.classes = Object.keys(exports).filter(c => exports[c].state !== "deleted");
    this.bindsDatabase = of("d1").length > 0;
    this.buckets = of("r2_bucket");
    return { id: worker, startup_time_ms: 1 };
  }
}

if (!isMainThread) {
  const account = new Account();
  const server = createServer(async (request, response) => {
    const parts = [];
    for await (const part of request) parts.push(part);
    const served = account.serve(request, Buffer.concat(parts));
    if (!served) return request.socket.destroy();
    const { status, reply } = served;
    response.writeHead(status, { "Content-Type": "application/json" }).end(JSON.stringify(reply));
  });
  // The test thread cannot see a connection end while it waits for a command.
  server.keepAliveTimeout = 600_000;
  server.listen(0, "127.0.0.1", () => parentPort.postMessage(server.address().port));
}

export async function openAccount() {
  const thread = new Worker(new URL(import.meta.url));
  const address = `http://127.0.0.1:${await new Promise(done => thread.once("message", done))}`;
  const state = async init => (await fetch(`${address}/state`, init)).json();
  return { api: `${address}/client/v4`, close: () => thread.terminate(), look: () => state(),
    change: values => state({ method: "PUT", body: JSON.stringify(values) }) };
}
