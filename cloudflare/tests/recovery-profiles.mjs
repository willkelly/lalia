// Synthetic native recovery clients. Never put a recovery code on argv.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export function run(binary, args, input = "", fail = false, env) {
  const result = spawnSync(binary, args, { input, encoding: "utf8", env });
  if (result.error) throw result.error;
  assert.equal(result.signal, null);
  for (const line of input.split("\n").filter(Boolean)) {
    assert.ok(!result.stderr.includes(line) && !result.stdout.includes(line));
  }
  assert.equal(result.status === 0, !fail, `${args[2] ?? "certification"}: exit ${result.status}`);
  if (fail) assert.equal(result.stdout, "");
  return result.stdout.trim();
}

export function profiles(t, service, binary = process.env.LALIA_PEER) {
  const root = mkdtempSync(join(tmpdir(), "recovery-peer-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const env = service && { ...process.env, LALIA_RECOVERY_SERVICE: service };
  const peer = (name, args, input, fail) => run(binary, [join(root, name), "network", ...args], input, fail, env);
  const json = (name, args, input) => JSON.parse(peer(name, args, input));
  function file(data) {
    const path = join(root, crypto.randomUUID());
    writeFileSync(path, JSON.stringify(data), { mode: 0o600 });
    return path;
  }
  return { root, peer, json, file };
}
