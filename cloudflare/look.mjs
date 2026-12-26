// Read what is live at Cloudflare before the service is replaced. It changes
// nothing there, and prints no IDs, e-mail addresses or values, only names and
// dates. What it cannot tell is "unknown", never fine. On this machine the tool
// `cf` may renew its saved login and write to its cache.
import { pathToFileURL } from "node:url";
import { cloudflare, database, date, installed, list, must, name, run, signIn, text, Unknown, worker } from "./live.mjs";

// Type of each stored value that the service had before there was a network, and
// still has.
const kept = {
  DISCORD_CLIENT_SECRET: "secret_text", RELAY_TOKEN_SHA256: "plain_text", PUBLIC_ORIGIN: "plain_text",
  DISCORD_CLIENT_ID: "plain_text", DISCORD_GUILD_ID: "plain_text", DISCORD_ROLE_ID: "plain_text",
};
// Those that came with the network.
const added = {
  MEMBER_KEY: "secret_text", ROSTER_SIGNING_KEY: "secret_text", NETWORK_ID: "plain_text", SIGNER: "plain_text",
  FOUNDER_DISCORD_ID: "plain_text",
};
export function look(run, print) {
  let open = 0;
  const marked = [];
  // A line that stands out is said again at the end.
  const mark = line => {
    marked.push(line);
    return line;
  };
  const { ask, live, only, oldDatabase, usersOf } = cloudflare(run, print);
  // Only a service with a network says which one. The old service had none.
  const replaced = () => only().bindings.some(b => b.name === "NETWORK_ID");
  const needed = () => replaced() ? { ...kept, ...added } : kept;
  const answer = (question, find) => {
    let lines;
    try {
      lines = find();
    } catch (error) {
      // Any other error comes from an answer of a form that was not expected.
      open++;
      lines = error instanceof Unknown ? [`unknown: ${error.message}`, ...error.way ? [error.way] : []] : ["unknown: an unexpected answer"];
    }
    print(`${question}\n${lines.map(line => `    ${line}`).join("\n")}\n`);
  };
  answer("Which version is live?", () => {
    const { since, versions } = live(worker);
    return versions.map(v => `number ${must(Number.isSafeInteger(v.number) && v.number, "a version without a number")
    }, uploaded ${date(v.created_on)}, live since ${since}`);
  });
  answer("Are the stored values there that the new service needs?", () => {
    const secrets = list(ask("secrets")).map(s => name(s.name));
    const bindings = only().bindings;
    const lines = Object.entries(needed()).map(([key, type]) => {
      const binding = bindings.find(b => b.name === key);
      const there = binding?.type === type && (type !== "secret_text" || secrets.includes(key));
      // Before this version the relays did not ask the service.
      if (key === "RELAY_TOKEN_SHA256" && !binding && !secrets.includes(key)) {
        return `${key}: not yet. The relays do not ask this service. node keys.mjs makes their token, and node deploy.mjs sets this.`;
      }
      return there ? `${key}: there`
        : mark(`${key}: ${binding || secrets.includes(key) ? "there, but not as expected" : "MISSING"}`);
    });
    const rest = secrets.filter(key => !(key in needed()));
    return [...lines, `Secrets that the new service does not use: ${rest.join(", ") || "none"}`];
  });
  answer("What else does it use?", () => only().bindings.filter(b => !(b.name in needed()) && b.type !== "secret_text")
    .map(b => `${b.name} (${b.type})`));
  answer(`Does anything else use its database or its objects?`, () => {
    const bindings = only().bindings;
    const d1 = bindings.filter(b => b.type === "d1").map(b => text(b.database_id ?? b.id));
    const data = oldDatabase();
    if (replaced()) must(!d1.length, "it uses a database, but this version has none");
    else {
      must(d1.length === 1, "it does not use exactly one database");
      must(data === d1[0], `its database is not ${database}`);
    }
    const objects = list(ask("objects")).filter(o => o.script === worker);
    const ids = new Set([...data ? [data] : [], ...objects.map(o => text(o.id))]);
    const bound = bindings.filter(b => b.type === "durable_object_namespace");
    must(bound.every(b => ids.has(b.namespace_id)), "it uses objects of another worker");
    const lines = [
      `${replaced() ? "Database of the old service" : "Its database"}: ${data ? database : "none"}`,
      `Its objects: ${objects.map(o => name(o.class)).join(", ") || "none"}`,
    ];
    const users = usersOf(ids);
    return [...lines, users.length ? mark(`ALSO USED BY: ${users.join(", ")}`) : "Used by nothing else"];
  });
  answer("Which addresses lead to it?", () => {
    const { references, subdomain } = ask("worker");
    const hosts = list(references?.domains).map(d => name(d.hostname));
    must(typeof subdomain?.enabled === "boolean", "an unexpected answer");
    return [...hosts, ...subdomain.enabled ? ["an address at workers.dev"] : [],
      ...hosts.length || subdomain.enabled ? [] : ["none"]];
  });
  print("Not looked at: addresses for previews, workers that only receive the log of others, versions of other\n"
    + `workers that are not live, a database of the old service that is not called ${database}, and routes of\n`
    + "a zone, which this tool cannot list. For the routes, open the worker in the dashboard, then Settings,\n"
    + "Domains & Routes. There should be only the address above.\n");
  if (marked.length) print(`THIS STANDS OUT:\n${marked.map(line => `    ${line}`).join("\n")}\n`);
  print(open ? `${open} answers are unknown. Do not go on.`
    : marked.length ? "Every question has an answer, but not every answer is as expected. Do not go on yet."
      : "Every question has an answer, and nothing stands out.");
  return open;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (!installed()) process.exit(1);
  const open = look(run, line => console.log(line));
  if (open) console.log(`If every answer is unknown, sign in first: ${signIn}`);
  process.exitCode = open ? 1 : 0;
}
