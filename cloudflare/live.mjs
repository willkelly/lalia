// Reads what is live at Cloudflare, with the tool `cf` that is installed here.
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

export const worker = "lalia-registration";
export const database = "lalia-accounts";
// Every command that can run. IDs are printed as the words in capitals.
const commands = {
  worker: () => ["workers", "get", worker],
  secrets: () => ["workers", "secrets", "list", `--worker=${worker}`],
  workers: () => ["workers", "list", "--per-page", "100"],
  deployments: name => ["workers", "deployments", "list", "--per-page", "100", `--worker=${name}`],
  version: (name, id) => ["workers", "versions", "get", id ?? "VERSION", `--worker=${name}`],
  objects: () => ["durable-objects", "namespaces", "list", "--per-page", "1000"],
  databases: () => ["d1", "list", "--per-page", "1000"],
  pages: () => ["pages", "list"],
};

// `way` says what to do, where that is not to sign in.
export class Unknown extends Error {
  constructor(what, way) {
    super(what);
    this.way = way;
  }
}
export const must = (value, what) => {
  if (!value) throw new Unknown(what);
  return value;
};
export const text = value => must(typeof value === "string" && value, "an unexpected answer");
// A name from an answer, in case it holds something else than a name.
export const name = value => must(/^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$/.test(text(value)) && !/[0-9a-f]{32}/i.test(value)
  && value, "an unexpected name");
export const uuid = value => must(/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(text(value)) && value,
  "an unexpected version");
export const list = value => must(Array.isArray(value) && value, "an unexpected answer");
export const date = value => new Date(must(Number.isFinite(Date.parse(text(value))) && value, "an unexpected date"))
  .toISOString().slice(0, 16).replace("T", " ") + " UTC";

// `run` runs the tool, `print` shows each command before it runs.
export function cloudflare(run, print) {
  const seen = new Map();
  const ask = (command, ...args) => {
    const key = JSON.stringify([command, ...args]);
    if (!seen.has(key)) {
      print(`$ cf ${commands[command](args[0]).join(" ")}`);
      seen.set(key, run(commands[command](...args)));
    }
    const { status, stdout, stderr } = seen.get(key);
    must(status === 0, "the command failed");
    let answer;
    try {
      answer = JSON.parse(stdout);
    } catch {
      throw new Unknown("the answer is not readable");
    }
    // The tool gives one page of a list, and the size of the whole list on
    // the side. Secrets have no pages, so there it can be missing.
    if (command !== "worker" && command !== "version") {
      const total = /^result_info: .*"total_count":(\d+)/m.exec(stderr)?.[1] ?? (command === "secrets" ? 0 : NaN);
      const rows = list(command === "deployments" ? answer?.deployments : answer);
      must(Number(total) <= rows.length, "the list may go on after its first page");
    }
    return answer;
  };
  // Every version that gets requests, with its bindings.
  const live = of => {
    const all = list(ask("deployments", of).deployments);
    all.forEach(d => date(d.created_on));
    const newest = all.reduce((a, b) => a && Date.parse(a.created_on) >= Date.parse(b.created_on) ? a : b, null);
    const versions = list(must(newest, "nothing is deployed").versions);
    must(versions.length, "the deployment names no version");
    return { since: date(newest.created_on), versions: versions.map(({ version_id: id }) => {
      const version = ask("version", of, uuid(id));
      must(version.id === id, "the answer is about another version");
      list(version.bindings).forEach(b => { name(b.name); name(b.type); });
      return version;
    }) };
  };
  const only = () => {
    const { versions } = live(worker);
    return must(versions.length === 1 && versions[0], "more than one version is live");
  };

  // The database of the old service, while it is there. The new one has none, so
  // only the name says which it is.
  const oldDatabase = () => {
    const found = list(ask("databases")).filter(d => d.name === database);
    must(found.length < 2, "two databases have the same name");
    return found[0] && text(found[0].uuid);
  };

  // Whatever else uses one of these databases or objects, or this worker.
  const usersOf = ids => {
    const users = [];
    const names = list(ask("workers")).map(w => name(w.name));
    must(names.includes(worker), "the list of workers does not have it");
    for (const other of names.filter(n => n !== worker)) {
      // A worker without a deployment gets no requests, but can hold on to them.
      if (!list(ask("deployments", other).deployments).length) {
        throw new Unknown(`the worker ${other} was never deployed, so this cannot tell what it uses`,
          `Delete or deploy ${other} in the dashboard, or leave it and ask, and then run this again.`);
      }
      for (const { bindings: theirs } of live(other).versions) {
        if (theirs.some(b => ids.has(b.database_id ?? b.id) || ids.has(b.namespace_id) || b.script_name === worker
          || b.service === worker)) users.push(`worker ${other}`);
      }
    }
    for (const project of list(ask("pages"))) {
      const configs = Object.values(must(project.deployment_configs, "a Pages project without its settings"));
      if (configs.some(c => Object.values(c.d1_databases ?? {}).some(d => ids.has(d.id))
        || Object.values(c.durable_object_namespaces ?? {}).some(o => ids.has(o.namespace_id))
        || Object.values(c.services ?? {}).some(s => s.service === worker))) users.push(`Pages project ${name(project.name)}`);
    }
    const { references } = ask("worker");
    for (const key of ["workers", "durable_objects", "queues", "dispatch_namespace_outbounds"]) {
      for (const user of list(references?.[key])) {
        const by = user.worker_name ?? user.queue_name ?? user.namespace_name ?? user.name;
        if (by !== worker) users.push(`${key.replaceAll("_", " ")}: ${name(by)}`);
      }
    }
    return [...new Set(users)];
  };

  return { ask, live, only, oldDatabase, usersOf };
}

export const folder = fileURLToPath(new URL(".", import.meta.url));
export const tool = `${folder}node_modules/.bin/cf`;
export const environment = { ...process.env, CF_SEND_TELEMETRY: "false" };
export function installed() {
  if (existsSync(tool)) return true;
  console.log("The Cloudflare tool is not installed in this folder, so nothing was done. Install it with: npm ci");
  return false;
}
// Only root writes there. The tool takes settings and code from the folder where
// it runs. This one wants every setting of the next deployment, even to read,
// and others can write to a folder like /tmp.
export const elsewhere = "/";
export const signIn = `(cd / && ${tool} auth login)`;
export const run = args => spawnSync(tool, args, { cwd: elsewhere, encoding: "utf8", env: environment,
  stdio: ["ignore", "pipe", "pipe"], maxBuffer: 2 ** 26 });
