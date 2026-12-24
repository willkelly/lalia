// The founder has lost a device, and nobody in the network may remove one of
// the founder. The holder of the network's key does it here:
//   node founder.mjs                 lists the founder's devices
//   node founder.mjs --remove CODE   removes one of them, for good
// The key comes from `pass` and stays in this process. What it signs says only
// "the newest roster, please" or "remove this device".
import { createPrivateKey, sign } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { read } from "./keys.mjs";
import { load } from "./rules.mjs";

const address = "https://auth.wilk.dev";
const text = data => new TextDecoder().decode(data);

export async function founder(code, keys, module, post, print) {
  const key = createPrivateKey({ key: Buffer.from(keys.secrets.ROSTER_SIGNING_KEY, "hex"), format: "der", type: "pkcs8" });
  const begin = roster => {
    const call = load(module);
    const { kind } = call("start", Buffer.from(keys.network, "hex"), Buffer.from(keys.signer, "hex"), roster);
    if (kind !== "holds") throw new Error("The service answered with a roster that these keys did not sign.");
    return call;
  };
  const ask = async (call, what, ...parts) => {
    const { data } = call("by key", ...parts);
    const sealed = call("sealed", sign(null, data, key)).data;
    const reply = await post(what, Buffer.from(sealed).toString("base64"));
    if (reply.refused) return { refused: reply.refused };
    return { call: begin(Buffer.from(reply.roster, "base64")) };
  };
  const devices = call => text(call("founder").data).split("\n").filter(Boolean).map(line => {
    const [id, shown, confirmed] = line.split(" ");
    return { id, code: shown, confirmed: confirmed === "true" };
  });
  const list = found => found.forEach(d => print(`    ${d.code}  ${d.confirmed ? "confirmed" : "not confirmed"}`));

  const newest = await ask(begin(Buffer.alloc(0)), "read");
  if (newest.refused === "not_set_up") {
    print("There is no network yet. Sign in with Lalia first.");
    return false;
  }
  if (newest.refused) {
    print(`The service refused these keys (${newest.refused}). Nothing was changed.`);
    return false;
  }
  const found = devices(newest.call);
  if (!code) {
    print("Devices of the founder:");
    list(found);
    print("Lalia shows the same codes under \"Devices\". To remove a lost one: node founder.mjs --remove CODE");
    return true;
  }
  const lost = found.find(d => d.code === code.toLowerCase());
  if (!lost) {
    print(`No active device of the founder has the code ${code}. Nothing was changed. There are:`);
    list(found);
    return false;
  }
  if (found.length === 1) {
    print("This is the founder's only device. Sign in on the new one first, then remove this one. Nothing was changed.");
    return false;
  }
  const done = await ask(newest.call, "change", Buffer.from(lost.id, "hex"));
  if (done.refused) {
    print(done.refused === "stale" ? "The network changed at the same moment. Nothing was changed by this. Run it again."
      : `The service refused it (${done.refused}). Nothing was changed.`);
    return false;
  }
  print(`${lost.code} is removed. Left:`);
  const left = devices(done.call);
  list(left);
  if (!left.some(d => d.confirmed)) print("None of these is confirmed. The founder has rights again once only one of them is left.");
  return true;
}

async function post(what, request) {
  const reply = await fetch(`${address}/network/${what}`, { method: "POST", redirect: "error",
    headers: { "Content-Type": "application/json" }, body: JSON.stringify({ request }) });
  if (reply.status !== 200) throw new Error(`${address} answered with ${reply.status}`);
  return reply.json();
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  const print = line => console.log(line);
  const rules = new URL("rules.wasm", import.meta.url);
  process.exitCode = 1;
  if (args.length && !(args.length === 2 && args[0] === "--remove")) print("Use: node founder.mjs [--remove CODE]");
  else if (!existsSync(rules)) print("rules.wasm is missing here. Make it first: ../tool/service-rules");
  else {
    const keys = read();
    if (!keys) print("The keys of the network could not be read from pass. Nothing was changed.");
    else {
      try {
        if (await founder(args[1], keys, new WebAssembly.Module(readFileSync(rules)), post, print)) process.exitCode = 0;
      } catch (error) {
        print(`No answer that counts: ${error.cause?.code ?? error.message}. Run it again: it changes nothing twice.`);
      }
    }
  }
}
