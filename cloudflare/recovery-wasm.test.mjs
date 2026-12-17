import assert from "node:assert/strict";
import test from "node:test";
import { recoveryVerifier } from "./recovery-wasm.mjs";

test("a trapped Worker verifier refuses the proof without hiding a broken ABI", () => {
  // (module (func (export "recovery_input") (param i32) (result i32) unreachable))
  const header = "0061736d01000000";
  const module = new WebAssembly.Module(Uint8Array.fromHex(header +
    "01060160017f017f030201000712010e7265636f766572795f696e70757400000a05010300000b"));
  assert.throws(() => new WebAssembly.Instance(module).exports.recovery_input(1), WebAssembly.RuntimeError);
  assert.equal(recoveryVerifier(module)({}), null);
  const broken = recoveryVerifier(new WebAssembly.Module(Uint8Array.fromHex(header)));
  assert.throws(() => broken({}), TypeError);
  // Reject an oversized directory before instantiation.
  assert.equal(broken({ proof: { directory: "a".repeat(10 * 1024 * 1024) } }), null);
});
