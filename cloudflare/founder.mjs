// The founder has lost a device, and nobody in the network may remove one of
// the founder. The holder of the network's key does it here:
//   node founder.mjs                 lists the founder's devices
//   node founder.mjs --remove CODE   removes one of them, for good
// Nobody else may let in the Discord bridge, and an admin cannot remove it:
//   node founder.mjs --bridge LINE     lets in the bridge that printed the line
//   node founder.mjs --remove-bridge   removes it, for good
//   node founder.mjs --house LINE      admits House as an ordinary member
// The key comes from `pass` and stays in this process. What it signs says only
// "the newest roster, please", "remove this device" or "let this bridge or House in".
import { createPrivateKey, sign } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { absent, address, entry, read } from "./keys.mjs";
import { load } from "./rules.mjs";

const text = data => new TextDecoder().decode(data);

// Questions to the service, signed with the key of the network.
function asking(keys, module, post) {
  const key = createPrivateKey({ key: Buffer.from(keys.secrets.ROSTER_SIGNING_KEY, "hex"), format: "der", type: "pkcs8" });
  const begin = roster => {
    const call = load(module);
    const { kind } = call("start", Buffer.from(keys.network, "hex"), Buffer.from(keys.signer, "hex"), roster);
    if (kind !== "holds") throw new Error("The service answered with a roster that these keys did not sign, or that these rules do not take.");
    return call;
  };
  const ask = async (call, what, op, ...parts) => {
    const { kind, data } = call(op, ...parts);
    if (kind === "refused") return { refused: text(data) };
    if (kind === "holds") return { call, already: true };
    if (kind !== "sign") throw new Error("The rules did not give a question to sign.");
    const sealed = call("sealed", sign(null, data, key));
    if (sealed.kind !== "holds") throw new Error("The question could not be signed.");
    const reply = await post(what, Buffer.from(sealed.data).toString("base64"));
    if (reply.refused) return { refused: reply.refused };
    // Before the first login the service has nothing, and refuses its key nothing.
    if (!reply.roster) return { refused: "not_set_up" };
    return { call: begin(Buffer.from(reply.roster, "base64")) };
  };
  return { ask, newest: () => ask(begin(Buffer.alloc(0)), "read", "by key") };
}

// How many people there are, and how many without a first device: numbers only.
// Changes nothing. Fails if these rules do not take the newest roster.
export async function people(keys, module, post) {
  const { refused, call } = await asking(keys, module, post).newest();
  if (refused) return { refused };
  const [all, without] = text(call("people").data).split(" ").map(Number);
  return { all, without };
}

const lines = data => text(data).split("\n").filter(Boolean).map(line => {
  const [id, code, yes] = line.split(" ");
  return { id, code, yes: yes === "true" };
});

// The newest roster, or nothing after a sentence that says why.
async function there(read, print) {
  const { refused, call } = await read();
  if (refused === "not_set_up") print("There is no network yet. Sign in with Lalia first.");
  else if (refused) print(`The service refused these keys (${refused}). Nothing was changed.`);
  return call;
}

const failed = refused => refused === "stale" ? "The network changed at the same moment. Nothing was changed by this. Run it again."
  : `The service refused it (${refused}). Nothing was changed.`;
const older = "The service is older than this command. Deploy it first. Nothing was changed.";

// Check the public line before asking for the PIN. Only the service signs a
// roster. A concurrent change leaves this command to be run again by hand.
export async function house(line, getKeys, module, post, print) {
  const bytes = Buffer.from(line);
  const checked = load(module)("check house", bytes);
  if (checked.kind !== "holds") {
    print("The House line or its enrollment proof is invalid. Nothing was changed.");
    return false;
  }
  const keys = getKeys();
  if (!keys) {
    print(`Nothing was changed. ${absent(keys, entry)}`);
    return false;
  }
  if (Buffer.from(checked.data).toString("hex") !== keys.network) {
    print("This House line belongs to another network. Nothing was changed.");
    return false;
  }
  const { ask, newest } = asking(keys, module, post);
  const call = await there(newest, print);
  if (!call) return false;
  const done = await ask(call, "change", "let house in", bytes);
  if (done.refused) {
    if (done.refused === "stale") print("Somebody else joined at the same moment. Run this again.");
    else if (done.refused === "wrong") print("The sign-in service is too old for this. Deploy the updated service first.");
    else if (["device_removed", "person_removed"].includes(done.refused)) print("House was removed. Use a fresh profile.");
    else if (done.refused === "device_taken") print("These keys conflict with a member or device. Nothing was changed.");
    else print(failed(done.refused));
    return false;
  }
  if (done.call("let house in", bytes).kind !== "holds") {
    print("The signed roster does not confirm this House. Check the network and run this again.");
    return false;
  }
  print(done.already ? "House is already in the network." : "Added House to the network as an ordinary member.");
  return true;
}

// Lets in the bridge of this line, or without a line removes the one there is.
export async function bridge(line, keys, module, post, print) {
  const { ask, newest } = asking(keys, module, post);
  const call = await there(newest, print);
  if (!call) return false;
  const [known] = lines(call("bridges").data);
  if (line === undefined) {
    if (!known) print("There is no bridge. Nothing was changed.");
    else if (!known.yes) print("The bridge is removed already.");
    else {
      const { refused } = await ask(call, "change", "by key", Buffer.from(known.id, "hex"));
      print(!refused ? "The bridge is removed. Its messages stay in Lalia. It can't come back."
        : refused === "not_allowed" ? older : failed(refused));
      return !refused;
    }
    return Boolean(known);
  }
  if (call("let bridge in", Buffer.from(line)).kind === "refused") {
    print("This is not the whole line that lalia-bridge printed. Nothing was changed.");
    return false;
  }
  if (known && !known.yes && line.includes(known.id)) {
    print("This bridge was removed. It can't come back. Nothing was changed.");
    return false;
  }
  const { refused } = await ask(call, "change", "let bridge in", Buffer.from(line));
  if (refused) {
    print(refused === "bridge_before" ? "A bridge was here before. Letting in a new one isn't built yet: it would write "
      + "every message a second time. Nothing was changed." : refused === "wrong" ? older : failed(refused));
    return false;
  }
  print(known ? "This bridge is in already. Its answer again:" : "The bridge is in. Give it this answer:");
  // Every member has these two values, and the bridge must know whom to believe.
  print(text(call("line").data));
  return true;
}

export async function founder(code, keys, module, post, print) {
  const { ask, newest } = asking(keys, module, post);
  const devices = call => lines(call("founder").data);
  const list = found => found.forEach(d => print(`    ${d.code}  ${d.yes ? "confirmed" : "not confirmed"}`));

  const call = await there(newest, print);
  if (!call) return false;
  const found = devices(call);
  if (!code) {
    print("Devices of the founder:");
    list(found);
    print("Lalia shows the same codes under \"Devices\". To remove a lost one: node founder.mjs --remove CODE");
    for (const { code, yes } of lines(call("bridges").data)) print(`The bridge: ${code}  ${yes ? "active" : "removed"}`);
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
  const done = await ask(call, "change", "by key", Buffer.from(lost.id, "hex"));
  if (done.refused) {
    print(failed(done.refused));
    return false;
  }
  print(`${lost.code} is removed. Left:`);
  const left = devices(done.call);
  list(left);
  if (!left.some(d => d.yes)) print("None of these is confirmed. The founder has rights again once only one of them is left.");
  return true;
}

export async function post(what, request) {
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
  const sizes = { "--remove": 2, "--bridge": 2, "--remove-bridge": 1, "--house": 2 };
  if (args.length && sizes[args[0]] !== args.length) {
    print("Use: node founder.mjs [--remove CODE | --bridge LINE | --remove-bridge | --house LINE]");
  }
  else if (!existsSync(rules)) print("rules.wasm is missing here. Make it first: ../tool/service-rules");
  else {
    try {
      const module = new WebAssembly.Module(readFileSync(rules));
      if (args[0] === "--house") {
        if (await house(args[1], read, module, post, print)) process.exitCode = 0;
      } else {
        const keys = read();
        const run = args[0]?.endsWith("bridge") ? bridge : founder;
        if (!keys) print(`Nothing was changed. ${absent(keys, entry)}`);
        else if (await run(args[1], keys, module, post, print)) process.exitCode = 0;
      }
    } catch (error) {
      print(`No answer that counts: ${error.cause?.code ?? error.message}. Run it again: it changes nothing twice.`);
    }
  }
}
