// Linux, via npm run test:rebuild. Only Miniflare's loopback is available.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { hash } from "node:crypto";
import { copyFileSync, cpSync, existsSync, globSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir, networkInterfaces } from "node:os";
import { dirname, join, resolve } from "node:path";
import { readBuild, sourceArchive } from "../notices.mjs";
import { scratch } from "./scratch.mjs";

assert.deepEqual(Object.keys(networkInterfaces()), ["lo"], "Run npm run test:rebuild in its network namespace");
const build = readBuild();
const archive = resolve(`.cloudflare${build.sourceURL}`);
const dir = scratch("worker-recipient-");
try {
  assert.ok(readFileSync(archive).equals(sourceArchive(build.source, build.modules, build.verifier)), "Stale Worker source archive");
  const root = join(dir, `lalia-${build.verifier ? "recovery-" : ""}worker-${build.source}`);
  const cwd = join(root, "cloudflare");
  // No inherited Git repository, credentials, deployment settings or original node_modules.
  const env = {
    PATH: process.env.PATH.split(":").filter(p => !p.endsWith("/node_modules/.bin")).join(":"),
    HOME: dir, TMPDIR: dir, GIT_CONFIG_NOSYSTEM: "1", GIT_CEILING_DIRECTORIES: dir,
    CI: "1", CF_TELEMETRY_DISABLED: "1", WRANGLER_SEND_METRICS: "false",
    npm_config_cache: join(dir, "cache"), npm_config_offline: "true", npm_config_audit: "false",
    PUBLIC_ORIGIN: "https://auth.example.org", DISCORD_CLIENT_ID: "123456789",
    DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222",
  };
  const run = (...args) => execFileSync(args[0], args.slice(1), { cwd, env, stdio: "inherit" });
  const read = file => readFileSync(join(cwd, file), "utf8");
  const json = file => JSON.parse(read(file));
  execFileSync("tar", ["-xzf", archive], { cwd: dir, env });
  if (build.verifier) {
    // Supply only the registry's resolution metadata. No extracted crates,
    // host Cargo config, target cache or binary from the original build.
    const cargo = process.env.CARGO_HOME || join(homedir(), ".cargo");
    const registry = "registry/index/index.crates.io-1949cf8c6b5b557f";
    cpSync(join(cargo, registry), join(dir, ".cargo", registry), { recursive: true });
    const rebuilt = join(dir, "rebuilt");
    execFileSync("python3", ["-B", "tool/recovery-source.py", "--supplied", "cargo", rebuilt],
      { cwd: root, env: { ...env, CARGO_BUILD_JOBS: "2" }, stdio: "inherit" });
    env.LALIA_RECOVERY_WASM = join(rebuilt, "lalia_core.wasm");
    env.RECOVERY_SERVICE = "ab".repeat(32);
    assert.equal(hash("sha256", readFileSync(env.LALIA_RECOVERY_WASM)), build.verifier.wasmSHA256);
    for (const name of ["index.json", "RUST-NOTICES.txt"]) {
      assert.ok(readFileSync(join(rebuilt, name)).equals(readFileSync(join(root, "cargo", name))), name);
    }
    console.log("Recovered the exact Wasm verifier and notices from the supplied crates.");
  }

  // Seed only other tools and native binaries from the host. Every contributing
  // package must be installed from the download, even with a warm host cache.
  const index = json("../npm/index.json");
  const supplied = new Set(index.packages.map(p => p.integrity));
  const host = process.env.npm_config_cache || process.env.NPM_CONFIG_CACHE || join(homedir(), ".npm");
  for (const { integrity } of Object.values(json("package-lock.json").packages)) {
    if (!integrity || supplied.has(integrity)) continue;
    const hex = Buffer.from(integrity.slice(7), "base64").toString("hex");
    const file = join("_cacache/content-v2/sha512", hex.slice(0, 2), hex.slice(2, 4), hex.slice(4));
    if (!existsSync(join(host, file))) continue; // Other platforms' optional packages.
    const target = join(env.npm_config_cache, file);
    mkdirSync(dirname(target), { recursive: true });
    copyFileSync(join(host, file), target);
  }
  run("npm", "cache", "add", "--offline", ...globSync(join(root, "npm/*.tgz")));
  run("npm", "ci", "--offline");
  renameSync(join(root, "npm"), join(dir, "inputs"));
  // Reconstruct the recipient's notice from the supplied supplements and
  // installed archive members, not the publisher's node_modules.
  const original = JSON.parse(readFileSync(".cloudflare/notices/SOURCE.json", "utf8"));
  assert.equal(original.source, build.source);
  const notices = ["Lalia registration Worker — third-party npm notices"];
  for (const { name, version, license, path, files } of original.packages) {
    notices.push(`\n=== ${name}@${version} (${license}) — ${path} ===`);
    for (const file of files) notices.push(`\n--- ${file} ---\n${read(file)}`);
  }
  assert.equal(read("../THIRD-PARTY.txt"), notices.join("\n") + "\n");
  // These default tests need the shared vectors and the recovery migration.
  run("node", "--test", "recovery-proof.test.mjs", "recovery-enrollment.test.mjs");
  run("npm", "run", "build");
  run("npm", "run", "test:runtime");
  if (build.verifier) {
    const [asset, ...extra] = globSync(".cloudflare/output/**/*.wasm", { cwd });
    assert.ok(asset && !extra.length);
    assert.equal(hash("sha256", readFileSync(join(cwd, asset))), build.verifier.wasmSHA256);
    // Exercise the independently deployable default build with the edited
    // helper below. Recovery's deployment gate runs this recipient test.
    delete env.LALIA_RECOVERY_WASM;
    delete env.RECOVERY_SERVICE;
    renameSync(join(root, "cargo"), join(dir, "rust-inputs"));
  }

  const id = "\0rolldown/runtime.js";
  const file = "virtual/rolldown-runtime.js";
  const marker = "globalThis.__laliaRecipientEdit = true;";
  const edited = `${marker}\n${read(file)}`;
  writeFileSync(join(cwd, file), edited);
  const rejected = spawnSync("npm", ["run", "build"], { cwd, env, encoding: "utf8" });
  assert.notEqual(rejected.status, 0);
  assert.match(rejected.stdout + rejected.stderr, /Unreviewed virtual source/);
  const overrides = json("virtual/overrides.json");
  overrides[file] = hash("sha256", edited);
  writeFileSync(join(cwd, "virtual/overrides.json"), JSON.stringify(overrides, null, 2) + "\n");

  // Commit only inside the fresh, extracted repository.
  run("git", "init", "-q", root);
  const vectors = "doc/vectors/recovery-service.json";
  run("git", "-C", root, "add", "LICENSE", "THIRD-PARTY.txt", "cloudflare", vectors,
    ...build.verifier ? ["backend", "tool", "channels.scm", "manifest.scm", "Cargo.toml", "Cargo.lock"] : []);
  run("git", "-c", "user.name=Recipient", "-c", "user.email=test@example.org",
    "commit", "--quiet", "--no-gpg-sign", "-m", "Edit the Worker runtime");
  run("npm", "run", "build");
  run("npm", "run", "notices");
  run("npm", "run", "deploy:checked", "--", "--check");
  const manifest = json(".cloudflare/notices/SOURCE.json");
  assert.notEqual(manifest.source, build.source);
  assert.ok(globSync(".cloudflare/output/**/*.js", { cwd }).some(p => read(p).includes(marker)));
  const prefix = `lalia-worker-${manifest.source}`;
  const member = path => execFileSync("tar", ["-xOzf", `.cloudflare${manifest.sourceURL}`, `${prefix}/${path}`],
    { cwd, env, encoding: "utf8" });
  const rebuilt = JSON.parse(member("npm/index.json"));
  if (!build.verifier) assert.equal(member("THIRD-PARTY.txt"), read("../THIRD-PARTY.txt"));
  assert.deepEqual(rebuilt.generated, manifest.generatedSources);
  assert.deepEqual(rebuilt.generated[id], {
    ...index.generated[id], mode: "overridden", sha256: overrides[file],
  });
  assert.equal(member(`cloudflare/${file}`), edited);
  assert.equal(member(vectors), read(`../${vectors}`));
  console.log("Offline recipient build served the edited helper with its original generator pin.");
} finally {
  rmSync(dir, { recursive: true, force: true });
}
