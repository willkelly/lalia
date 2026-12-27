// Synthetic keys and devices for tests with or without the Worker runtime.
import { readFileSync } from "node:fs";

export const network = "07".repeat(32);
export const signer = "3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29"; // of the seed 0
export const signingKey = "302e020100300506032b657004220420" + "00".repeat(32);

const wasm = new WebAssembly.Instance(new WebAssembly.Module(readFileSync("tests/devices.wasm"))).exports;
function call(op, device, ...parts) {
  const input = Buffer.concat([Buffer.of(device), Buffer.from(network, "hex"), ...parts]);
  const at = wasm.input(input.length);
  new Uint8Array(wasm.memory.buffer, at, input.length).set(input);
  const length = wasm.call(op);
  return Buffer.from(new Uint8Array(wasm.memory.buffer, wasm.output(), length));
}
const unhex = text => Buffer.from(text, "hex");
const number = n => { const bytes = Buffer.alloc(8); bytes.writeBigUInt64LE(BigInt(n)); return bytes; };

// What the devices of the app send, made by the app's own Rust.
export const devices = {
  join: (device, member, name) => call(0, device, unhex(member), Buffer.from(name)).toString("base64"),
  read: (device, roster) => call(1, device, Buffer.from(roster ?? "", "base64")).toString("base64"),
  remove: (device, base, member) => call(2, device, number(base), Buffer.of(0), unhex(member)).toString("base64"),
  letIn: (device, base, member) => call(2, device, number(base), Buffer.of(1), unhex(member)).toString("base64"),
  makeAdmin: (device, base, member) => call(2, device, number(base), Buffer.of(2), unhex(member)).toString("base64"),
  removeAdmin: (device, base, member) => call(2, device, number(base), Buffer.of(3), unhex(member)).toString("base64"),
  channel: (device, base, n) => call(5, device, number(base), Buffer.of(n)).toString("base64"),
  yes: (device, base, member, other) => call(7, device, number(base), unhex(member), Buffer.of(other)).toString("base64"),
  bridgeLine: device => call(10, device).toString(),
  houseLine: (device, other = "") => call(12, device, unhex(other)).toString(),
  mirror: (device, base, discord, from, to) => call(11, device, number(base), number(discord), Buffer.of(from === null ? 0 : 1),
    Buffer.from(`${from ?? ""}\n${to}`)).toString("base64"),
  code: device => call(8, device).toString(),
  id: device => call(3, device).toString("hex"),
};

// A roster as a device reads it, or null if it would refuse it.
export function describe(roster) {
  const text = call(4, 0, unhex(signer), Buffer.from(roster, "base64")).toString();
  if (!text) return null;
  const lines = text.split("\n").map(line => line.split(" "));
  const of = kind => lines.filter(([k]) => k === kind).map(([, ...rest]) => rest);
  return {
    version: Number(of("version")[0][0]),
    members: new Map(of("member").map(([id, active, role, ...name]) => [id, { active: active === "true", role, name: name.join(" ") }])),
    devices: new Map(of("device").map(([id, active, owner]) => [id, { active: active === "true", owner }])),
    bridges: of("bridge").map(([id, active]) => ({ id, active: active === "true" })),
    mirrored: of("mirrored").map(name => name.join(" ")),
    readers: of("reader").map(([id]) => id),
  };
}
