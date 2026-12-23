import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { generateKeyPairSync, hash, randomBytes } from "node:crypto";
import { mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { stamp, virtualInputs } from "./notices.mjs";
import { scratch } from "./tests/scratch.mjs";

const output = ".cloudflare/output/v1";
const worker = `${output}/workers/default`;
const authBurst = { type: "rate-limit", namespace: "1763452881", simple: { limit: 80, period: 10 } };
const notices = ".cloudflare/notices";
const vectors = "doc/vectors/recovery-service.json";
const plugin = "node_modules/@cloudflare/vite-plugin";
const nested = "node_modules/app/node_modules/@cloudflare/vite-plugin";
const virtual = new Map([
  ["\0rolldown/runtime.js", "virtual/rolldown-runtime.js"],
  ["\0virtual:cloudflare/worker-entry", "virtual/cloudflare-worker-entry.js"],
  ["\0virtual:cloudflare/export-types", "virtual/cloudflare-export-types.js"],
]);

function fixture(t, { zod, missingLicense = false } = {}) {
  const dir = scratch("worker-notices-");
  t.after(() => rmSync(dir, { recursive: true }));
  const cwd = join(dir, "cloudflare");
  const home = join(cwd, ".cloudflare/home");
  const cache = join(home, ".npm");
  const env = { ...process.env, HOME: home, npm_config_cache: cache, NPM_CONFIG_CACHE: "" };
  delete env.TEST_VERIFIER;
  env.TEST_CREDIT = zod ? "1" : "0";
  const file = path => join(cwd, path);
  const read = path => readFileSync(file(path), "utf8");
  const write = (path, data) => {
    mkdirSync(dirname(file(path)), { recursive: true });
    writeFileSync(file(path), data);
  };
  const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
  const commit = () => git("-c", "user.name=Test", "-c", "user.email=test@example.org",
    "commit", "--quiet", "--no-gpg-sign", "-m", "Fixture");
  function node(script, expected, ...args) {
    const result = spawnSync(process.execPath, [join(import.meta.dirname, script), ...args], { cwd, env, encoding: "utf8" });
    assert.equal(result.status, expected ? 1 : 0, result.stderr);
    if (expected) assert.match(result.stderr, expected);
  }
  const build = expected => node("tests/notice-fixture.mjs", expected);
  const run = (expected, ...args) => node("notices.mjs", expected, ...args);
  write(".gitignore", "node_modules/\n.cloudflare/\n.env\n");
  git("init", "-q", "..");
  write("../LICENSE", "Project license");
  write(`../${vectors}`, readFileSync(join(import.meta.dirname, "..", vectors)));
  write("../doc/vectors/unrelated.json", "Outside Worker");
  write("../unrelated.txt", "Outside Worker");
  write(".env", "Local settings");
  write("README.md", "Build instructions");
  write("entry.mjs", "export default {};");
  for (const path of [...virtual.values(), "virtual/overrides.json"]) write(path, readFileSync(join(import.meta.dirname, path)));
  const packages = {};
  const archives = {};
  for (const [path, version] of [[plugin, "1"], [nested, "2.0.3"],
    ["node_modules/rolldown", "3"], ["node_modules/test-only", "4"],
    ...zod ? [["node_modules/zod", zod]] : []]) {
    const name = path.split("node_modules/").at(-1);
    const files = {
      "package.json": JSON.stringify({ name, version, license: "MIT" }),
      "main.js": `export default "${version}";`,
      "LICENSE.md": `License for ${name}@${version}`,
    };
    if (path === nested) files["CopyrightNotice.txt"] = "Author of nested version";
    if (missingLicense && path === (zod ? "node_modules/zod" : nested)) delete files["LICENSE.md"];
    for (const [member, data] of Object.entries(files)) {
      write(`${path}/${member}`, data);
      write(`.cloudflare/package/${member}`, data);
    }
    const bytes = execFileSync("tar", ["--format=ustar", "-czf", "-", ...Object.keys(files).map(f => `package/${f}`)],
      { cwd: file(".cloudflare") });
    const digest = hash("sha512", bytes);
    packages[path] = { version, license: "MIT", integrity: `sha512-${hash("sha512", bytes, "base64")}` };
    archives[path] = join(cache, "_cacache/content-v2/sha512", digest.slice(0, 2), digest.slice(2, 4), digest.slice(4));
    mkdirSync(dirname(archives[path]), { recursive: true });
    writeFileSync(archives[path], bytes);
  }
  write("package-lock.json", JSON.stringify({ packages }));
  git("add", "..");
  commit();
  write(`${output}/config.json`, "{}");
  write(`${worker}/worker.config.json`, JSON.stringify({
    assets: { runWorkerFirst: true }, env: { AUTH_BURST: authBurst, SOURCE: { type: "assets" } },
    binding: "not for publication",
  }));
  write(`${worker}/bundle/assets/lazy.js`, "lazy");
  return { cwd, file, read, write, git, commit, node, build, run, packages, archives, env };
}

test("reject changed, missing and unknown generators even in development", () => {
  const inputs = virtualInputs();
  for (const id of virtual.keys()) {
    assert.throws(() => inputs.transform("local build settings", id), /Unexpected generator output/);
  }
  assert.throws(() => inputs.check(), /Missing generated Worker input/);
  assert.throws(() => inputs.transform("", "\0unknown"), /Unknown virtual Worker input/);
});

test("reject stale or unknown overrides", t => {
  const { write, git, commit, build } = fixture(t);
  write("virtual/overrides.json", JSON.stringify({ "virtual/rolldown-runtime.js": "0".repeat(64) }));
  git("add", ".");
  commit();
  build(/Unreviewed virtual source/);
  write("virtual/overrides.json", JSON.stringify({ "virtual/unknown.js": "0".repeat(64) }));
  git("add", ".");
  commit();
  build(/Unknown virtual source/);
});

test("a clean checkout cannot skip the source offer with a null stamp", t => {
  const { write, node, run } = fixture(t);
  write(stamp, "null");
  run(/clean Git commit/);
  node("check-runtime.mjs", /clean Git commit/);
});

test("deployment requires the auth burst limit and only the production hostname", t => {
  const { write, git, commit, env, build, run, node } = fixture(t);
  // Exercise the CLI and notice checks; the fixture has no registration API.
  write("check-runtime.mjs", "");
  write("notices.mjs", readFileSync(new URL("./notices.mjs", import.meta.url)));
  git("add", ".");
  commit();
  const host = "login.example.org";
  const settings = {
    PUBLIC_ORIGIN: `https://${host}`, DISCORD_CLIENT_ID: "123456789",
    DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222",
  };
  Object.assign(env, settings, { GOOGLE_CLIENT_ID: "", RESET_FROM: "", RECOVERY_SERVICE: "" });
  const config = {
    assets: { runWorkerFirst: true },
    env: {
      SOURCE: { type: "assets" },
      ...Object.fromEntries(Object.entries(settings).map(([key, value]) => [key, { type: "text", value }])),
      AUTH_DB: { type: "d1", name: "lalia-accounts" },
      BETTER_AUTH_SECRET: { type: "secret" }, DISCORD_CLIENT_SECRET: { type: "secret" },
      AUTH_BURST: authBurst,
    },
    domains: [host], workersDev: false, previewUrls: false,
    exports: { Registration: { type: "durable-object", storage: "sqlite" } },
  };
  const configure = changes => write(`${worker}/worker.config.json`, JSON.stringify({ ...config, ...changes }));
  configure({});
  build();
  run();
  node("deploy.mjs", null, "--check");

  for (const extra of [{ exports: { ...config.exports, Other: config.exports.Registration } },
    { env: { ...config.env, AUTH_DB: { type: "secret" } } },
    { env: { ...config.env, DISCORD_CLIENT_SECRET: undefined } },
    { env: { ...config.env, ANOTHER_BINDING: { type: "secret" } } }]) {
    configure(extra);
    node("deploy.mjs", /Unexpected Worker exports or bindings/, "--check");
  }
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const pin = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url").toString("hex");
  const object = { ...config.exports, Recovery: { type: "durable-object", storage: "sqlite" } };
  const service = { type: "text", value: pin };
  const secret = { type: "secret" };
  const recovery = { ...config.env, RECOVERY_SERVICE: service, RECOVERY_SIGNING_KEY: secret };
  for (const extra of [{ exports: object }, { env: { ...config.env, RECOVERY_SERVICE: service } },
    { env: { ...config.env, RECOVERY_SIGNING_KEY: secret } }, { exports: object, env: recovery }]) {
    configure(extra);
    node("deploy.mjs", /explicit --with-recovery/, "--check");
  }
  env.RECOVERY_SERVICE = pin;
  for (const extra of [{}, { env: recovery }, { exports: object, env: { ...recovery, RECOVERY_SIGNING_KEY: {} } },
    { exports: object, env: { ...recovery, RECOVERY_SERVICE: { type: "text", value: "cd".repeat(32) } } }]) {
    configure(extra);
    node("deploy.mjs", /matching public pin/, "--with-recovery", "--check");
  }
  configure({ exports: object, env: recovery });
  build();
  // Public bindings alone must never turn this JS-only fixture into a
  // deployable recovery build, even with a matching signing key.
  run(/Recovery export requires verifier provenance/);
  node("deploy.mjs", /Recovery export requires verifier provenance/, "--with-recovery", "--check");
  const dir = scratch("test-keys-");
  t.after(() => rmSync(dir, { recursive: true }));
  const file = join(dir, "synthetic.json");
  const verify = expected => node("deploy.mjs", expected, "--with-recovery", "--check", "--secrets-file", file);
  const encode = key => JSON.stringify({ RECOVERY_SIGNING_KEY: key.export({ type: "pkcs8", format: "der" }).toString("hex") });
  for (const invalid of ["{}", "not JSON", encode(generateKeyPairSync("ed25519").privateKey)]) {
    writeFileSync(file, invalid, { mode: 0o600 });
    verify(/signing key unavailable or does not match/);
  }
  writeFileSync(file, encode(privateKey));
  verify(/Recovery export requires verifier provenance/);
  env.RECOVERY_SERVICE = "";

  for (const binding of [undefined, { ...authBurst, type: "text" }, { ...authBurst, namespace: "1" },
    { ...authBurst, simple: { limit: 20, period: 10 } }, { ...authBurst, simple: { limit: 80, period: 60 } }]) {
    configure({ env: { ...config.env, AUTH_BURST: binding } });
    node("deploy.mjs", /must bind AUTH_BURST/, "--check");
  }
  for (const domains of [undefined, host, [], ["other.example.org"], [host, host],
    [host, "other.example.org"], [{ hostname: host, production: true, previews: true }]]) {
    configure({ domains });
    node("deploy.mjs", /sole custom domain/, "--check");
  }
  for (const key of ["workersDev", "previewUrls"]) {
    for (const value of [undefined, true, "false"]) {
      configure({ [key]: value });
      node("deploy.mjs", /explicitly disable workersDev and previewUrls/, "--check");
    }
  }
  const pattern = "other.example.org/*";
  for (const extra of [{ route: pattern }, { routes: [pattern] }, { triggers: [{ type: "fetch", pattern }] },
    { triggers: [{ type: "scheduled", schedule: "0 * * * *" }] }]) {
    configure(extra);
    node("deploy.mjs", /additional routes or triggers/, "--check");
  }
  for (const value of [`http://${host}`, `https://${host}:8443`, `https://${host}/`]) {
    env.PUBLIC_ORIGIN = value;
    configure({ env: { ...config.env, PUBLIC_ORIGIN: { value } } });
    node("deploy.mjs", /canonical HTTPS origin/, "--check");
  }
});

test("release rejects a stale SOURCE.json digest for the anonymous download", t => {
  const { build, run, read, write, node } = fixture(t);
  build();
  run();
  run(null, "--check");
  const path = `${notices}/SOURCE.json`;
  const manifest = JSON.parse(read(path));
  const digest = manifest.archiveSHA256;
  manifest.archiveSHA256 = (digest[0] === "0" ? "1" : "0") + digest.slice(1);
  write(path, JSON.stringify(manifest, null, 2) + "\n");
  node("check-runtime.mjs", /AssertionError .*Anonymous download differs from SOURCE\.json/, "--release");
});

test("a matching output stamp does not excuse a different asset or advertised digest", t => {
  const { build, run, read, write } = fixture(t);
  build();
  run();
  const { sourceURL } = JSON.parse(read(stamp));
  for (const entry of ["v1/workers/default/bundle/index.js", `v1/workers/default/assets${sourceURL}`]) {
    build();
    const changed = "changed";
    write(`.cloudflare/output/${entry}`, changed);
    const metadata = JSON.parse(read(stamp));
    metadata.outputSHA256[entry] = hash("sha256", changed);
    write(stamp, JSON.stringify(metadata));
    run(/Worker source asset or notices changed/, "--check");
  }
});

test("the sole static asset is bounded and never takes precedence over the Worker", t => {
  const { build, run, read, write, file } = fixture(t);
  const config = `${worker}/worker.config.json`;
  const original = JSON.parse(read(config));
  write(config, JSON.stringify({ ...original, assets: { runWorkerFirst: false } }));
  build();
  run(/handle requests before its source asset/);
  write(config, JSON.stringify(original));
  const extra = `${worker}/assets/local.txt`;
  write(extra, "private");
  build();
  run(/metadata does not cover/);
  rmSync(file(extra));
  const metadata = JSON.parse(read(stamp));
  const path = `v1/workers/default/assets${metadata.sourceURL}`;
  const oversized = Buffer.alloc(25 * 1024 * 1024 + 1);
  write(`.cloudflare/output/${path}`, oversized);
  delete metadata.outputSHA256["v1/workers/default/assets/local.txt"];
  metadata.outputSHA256[path] = hash("sha256", oversized);
  write(stamp, JSON.stringify(metadata));
  run(/25 MiB static asset limit/);
});

test("the same commit, inputs and notices produce the same archive bytes", t => {
  const { file, write, build, run, read, env } = fixture(t);
  build();
  run();
  const { sourceURL, archiveSHA256 } = JSON.parse(read(`${notices}/SOURCE.json`));
  const archive = file(`.cloudflare${sourceURL}`);
  const first = readFileSync(archive);
  assert.equal(hash("sha256", first), archiveSHA256);
  rmSync(archive);
  write(".env", "Other private settings");
  const config = `${worker}/worker.config.json`;
  write(config, JSON.stringify({ ...JSON.parse(read(config)), binding: "other build settings" }));
  delete env.npm_config_cache;
  build();
  run();
  assert.deepEqual(readFileSync(archive), first);
});

test("release requires the exact cached packages and installed chunk inputs", t => {
  const { archives, build, run, write, env } = fixture(t);
  build();
  run();
  const cache = env.npm_config_cache;
  env.npm_config_cache = join(cache, "empty");
  run(/Missing npm archive/, "--check");
  env.npm_config_cache = cache;
  write(`${nested}/main.js`, "changed lazy dependency");
  run(/Installed file differs from locked npm archive: .*main\.js/, "--check");
  write(`${nested}/main.js`, 'export default "2.0.3";');
  writeFileSync(archives["node_modules/rolldown"], "changed generator");
  build(/npm archive integrity mismatch: node_modules\/rolldown/);
});

test("recovery provenance binds the module, source list, crates, notices and exact index", t => {
  const { cwd, file, write, read, git, commit, build, run, env } = fixture(t);
  const dir = ".cloudflare/verifier";
  const wasm = Buffer.from("0061736d01000000", "hex");
  const archive = "example-1.0.0.crate";
  const inputs = { "backend/core/src/lib.rs": "// fixture", "tool/recovery-files": "backend/core/src/lib.rs\ntool/recovery-files\n" };
  const index = {
    inputs: Object.fromEntries(Object.entries(inputs).map(([name, text]) => [name, hash("sha256", text)])),
    packages: [{ archive, sha256: hash("sha256", "crate") }],
    noticesSHA256: hash("sha256", "licenses"),
    wasmSHA256: hash("sha256", wasm),
    rekeySHA256: hash("sha256", wasm),
  };
  for (const [name, text] of Object.entries(inputs)) write(`../${name}`, text);
  write("recovery-entry.mjs", "export class Recovery {}");
  git("add", "..");
  commit();
  env.TEST_VERIFIER = "1";
  env.LALIA_RECOVERY_WASM = file(`${dir}/lalia_core.wasm`);
  const originals = {
    [archive]: "crate", "RUST-NOTICES.txt": "licenses", "lalia_core.wasm": wasm, "lalia_rekey.wasm": wasm,
    "index.json": JSON.stringify(index),
  };
  for (const [name, data] of Object.entries(originals)) write(`${dir}/${name}`, data);
  write(`${dir}/unrelated.crate`, "private");
  build();
  run();
  const { sourceURL } = JSON.parse(read(stamp));
  const prefix = `lalia-recovery-worker-${git("rev-parse", "HEAD")}`;
  assert.equal(sourceURL, `/source/${prefix}-src.tar.gz`);
  const files = execFileSync("tar", ["-tzf", `.cloudflare${sourceURL}`], { cwd, encoding: "utf8" }).split("\n");
  for (const path of Object.keys(inputs)) assert.ok(files.includes(`${prefix}/${path}`));
  assert.deepEqual(files.filter(path => path.startsWith(`${prefix}/cargo/`)),
    [archive, "RUST-NOTICES.txt", "index.json"].map(name => `${prefix}/cargo/${name}`));
  assert.ok(!files.some(name => name.endsWith(".wasm")));
  // (module (import "a" "b" (memory 1))) with a matching build digest.
  const imported = Buffer.concat([wasm, Buffer.from("02080101610162020001", "hex")]);
  write(`${dir}/lalia_core.wasm`, imported);
  write(`${dir}/index.json`, JSON.stringify({ ...index, wasmSHA256: hash("sha256", imported) }));
  run(/exact import-free recovery verifier/, "--check");
  write(`${dir}/lalia_core.wasm`, wasm);
  write(`${dir}/index.json`, originals["index.json"]);
  for (const [name, bytes, error] of [
    ["lalia_core.wasm", Buffer.concat([wasm, Buffer.from([0, 1, 0])]), /exact import-free recovery verifier/],
    ["lalia_rekey.wasm", imported, /exact import-free browser rekey module/],
    [archive, "modified", /Changed verifier input: example/],
    ["RUST-NOTICES.txt", "modified", /Changed verifier input: RUST-NOTICES/],
    ["index.json", JSON.stringify(index, null, 2), /Verifier changed since build/],
    ["index.json", JSON.stringify({ ...index, inputs: { ...index.inputs, "unrelated.txt": "" } }),
      /Changed recovery verifier inputs/],
  ]) {
    write(`${dir}/${name}`, bytes);
    run(error, "--check");
    write(`${dir}/${name}`, originals[name]);
  }
  run(null, "--check");
  write("../backend/core/src/lib.rs", "// changed after compilation");
  git("add", "..");
  commit();
  build(/Changed recovery verifier inputs/);
});

test("deployment reserves headroom across the complete set of compressed modules", t => {
  const { write, build, run } = fixture(t);
  // A large but compressible chunk fits; a smaller high-entropy chunk
  // would fit under 10 MiB but leave too little room to deploy.
  write(`${worker}/bundle/assets/lazy.js`, " ".repeat(11 * 1024 * 1024));
  build();
  run();
  write(`${worker}/bundle/assets/lazy.js`, randomBytes(9984 * 1024));
  build();
  run(/Worker gzip estimate: .*Require at least 512 KiB free/);
});

test("module credits accompany the original license in both the notice and source offer", t => {
  const { cwd, file, read, write, git, commit, build, run } = fixture(t, { zod: "4.6.6" });
  const path = "notice-supplements/zod@4.6.6.txt";
  build(/Review module credits for zod@4\.6\.6/);
  const credit = readFileSync(new URL(path, import.meta.url), "utf8");
  write(path, credit);
  git("add", path);
  commit();
  build();
  run();
  const manifest = JSON.parse(read(`${notices}/SOURCE.json`));
  assert.deepEqual(manifest.packages.find(p => p.name === "zod").files, ["node_modules/zod/LICENSE.md", path]);
  const member = name => execFileSync("tar", ["-xOzf", `.cloudflare${manifest.sourceURL}`,
    `lalia-worker-${manifest.source}/${name}`], { cwd, encoding: "utf8" });
  assert.equal(member(`cloudflare/${path}`), credit);
  const text = member("THIRD-PARTY.txt");
  assert.ok(text.includes("License for zod@4.6.6"));
  assert.ok(text.includes(credit));
  assert.match(text, /Brock Adams[\s\S]*CC BY-SA 2\.5/);
  assert.match(text, /Copyright \(c\) Fabian Hiller[\s\S]*Permission is hereby granted/);
  rmSync(file("node_modules/zod/LICENSE.md"));
  run(/Installed notices differ from locked npm archive: node_modules\/zod/, "--check");
});

test("a package upgrade needs fresh module credit review", t => {
  const { build } = fixture(t, { zod: "4.6.7" });
  build(/Review module credits for zod@4\.6\.7/);
});

test("module credits alone cannot supply the package license", t => {
  const { write, git, commit, build, run } = fixture(t, { zod: "4.6.6", missingLicense: true });
  write("notice-supplements/zod@4.6.6.txt", "Additional credits");
  git("add", ".");
  commit();
  build();
  run(/missing license text.*zod@4\.6\.6/);
});

test("notices follow the built chunks, installed texts and clean source commit", t => {
  const { cwd, file, read, write, git, commit, build, run, packages, archives } = fixture(t);
  build();
  run();
  const text = read(`${notices}/THIRD-PARTY.txt`);
  assert.match(text, /License for @cloudflare\/vite-plugin@1/);
  assert.match(text, /License for @cloudflare\/vite-plugin@2\.0\.3/);
  assert.match(text, /Author of nested version/);
  assert.match(text, /License for rolldown@3/);
  assert.doesNotMatch(text, /test-only/);
  const source = read(`${notices}/SOURCE.json`);
  const revision = git("rev-parse", "HEAD");
  assert.equal(JSON.parse(source).source, revision);
  const prefix = `lalia-worker-${revision}`;
  assert.equal(JSON.parse(source).sourceURL, `/source/${prefix}-src.tar.gz`);
  assert.doesNotMatch(source, /not for publication/);
  const archive = `.cloudflare/source/${prefix}-src.tar.gz`;
  const tar = (...args) => execFileSync("tar", args, { cwd, encoding: "utf8" });
  const index = JSON.parse(tar("-xOzf", archive, `${prefix}/npm/index.json`));
  assert.deepEqual(JSON.parse(source).generatedSources, index.generated);
  assert.deepEqual(JSON.parse(source).generated, {
    "\0rolldown/runtime.js": "node_modules/rolldown", "\0virtual:cloudflare/worker-entry": plugin,
  });
  assert.equal(Object.keys(index.generated).length, virtual.size);
  const overrides = JSON.parse(read("virtual/overrides.json"));
  for (const [id, path] of virtual) {
    const source = tar("-xOzf", archive, `${prefix}/cloudflare/${path}`);
    assert.equal(source, read(path));
    const input = index.generated[id];
    assert.equal(input.origin, id.includes("rolldown") ? "node_modules/rolldown" : plugin);
    assert.equal(input.file, `cloudflare/${path}`);
    assert.equal(input.sha256, hash("sha256", source));
    assert.equal(input.mode, overrides[path] ? "overridden" : "pinned");
    assert.equal(input.sha256, overrides[path] ?? input.generatorSHA256);
  }
  assert.deepEqual(index.packages.map(p => p.path), [plugin, nested, "node_modules/rolldown"]);
  for (const { path, name, version, integrity, archive: filename } of index.packages) {
    assert.equal(name, path.split("node_modules/").at(-1));
    assert.equal(version, packages[path].version);
    assert.equal(integrity, packages[path].integrity);
    const bytes = execFileSync("tar", ["-xOzf", archive, `${prefix}/npm/${filename}`], { cwd });
    assert.deepEqual(bytes, readFileSync(archives[path]));
  }
  assert.deepEqual(tar("-tzf", archive).trim().split("\n"), [
    `${prefix}/`, `${prefix}/LICENSE`, `${prefix}/cloudflare/`, `${prefix}/cloudflare/.gitignore`,
    `${prefix}/cloudflare/README.md`, `${prefix}/cloudflare/entry.mjs`,
    `${prefix}/cloudflare/package-lock.json`, `${prefix}/cloudflare/virtual/`,
    ...[...virtual.values(), "virtual/overrides.json"].sort().map(path => `${prefix}/cloudflare/${path}`),
    `${prefix}/doc/`, `${prefix}/doc/vectors/`, `${prefix}/${vectors}`,
    ...index.packages.map(p => `${prefix}/npm/${p.archive}`),
    `${prefix}/npm/index.json`, `${prefix}/THIRD-PARTY.txt`,
  ]);
  assert.equal(tar("-xOzf", archive, `${prefix}/THIRD-PARTY.txt`), text);
  assert.equal(tar("-xOzf", archive, `${prefix}/cloudflare/entry.mjs`), "export default {};");
  assert.equal(tar("-xOzf", archive, `${prefix}/cloudflare/package-lock.json`), JSON.stringify({ packages }));
  assert.equal(tar("-xOzf", archive, `${prefix}/${vectors}`), read(`../${vectors}`));
  run(null, "--check");
  write(archive, "modified");
  run(/Stale notices/, "--check");
  run();
  write(`${nested}/LICENSE.md`, "Different license");
  run(/Installed file differs from locked npm archive: .*LICENSE\.md/);
  write(`${nested}/LICENSE.md`, "License for @cloudflare/vite-plugin@2.0.3");
  write(`${notices}/THIRD-PARTY.txt`, "modified");
  run(/Stale notices/, "--check");
  write(`${worker}/bundle/assets/lazy.js`, "modified");
  run(/changed since build/);
  build();
  rmSync(file(`${nested}/CopyrightNotice.txt`));
  run(/Installed notices differ from locked npm archive/);
});

test("a tracked supplement can supply a license missing from the original archive", t => {
  const { write, git, commit, build, run } = fixture(t, { missingLicense: true });
  build();
  run(/missing license text.*@cloudflare\/vite-plugin@2\.0\.3/);
  run(/missing license text/, "--check");
  write("notice-supplements/@cloudflare/vite-plugin@2.0.3.txt", "Reviewed text and provenance");
  run(/clean Git commit/);
  git("add", ".");
  commit();
  run(/clean Git commit/);
  build();
  run();
  run(null, "--check");
  write(`${nested}/package.json`, '{"name":"@cloudflare/vite-plugin","version":"1","license":"MIT"}');
  run(/inconsistent package metadata/);
  write(`${nested}/package.json`, JSON.stringify({ name: "@cloudflare/vite-plugin", version: "2.0.3", license: "MIT" }));
  write(`${worker}/bundle/unexpected.js`, "extra");
  build();
  run(/does not cover/);
});

for (const path of ["deploy.env", "local.mjs", "x.config.ts", "tests/local.mjs"]) {
  test(`refuse committed, unreviewed cloudflare/${path} by name`, t => {
    const { write, git, commit, build } = fixture(t);
    write(path, "private settings");
    git("add", path);
    commit();
    build(new RegExp(`unreviewed Worker source "cloudflare/${RegExp.escape(path)}".*publicSources`));
  });
}

for (const path of ["cloudflare/limits.mjs", vectors]) {
  test(`the approved ${path} cannot be a symlink to local settings`, t => {
    const { file, git, commit, build } = fixture(t);
    rmSync(file(`../${path}`), { force: true });
    symlinkSync(file(".env"), file(`../${path}`));
    git("add", `../${path}`);
    commit();
    build(new RegExp(`must be a regular file: "${RegExp.escape(path)}"`));
  });
}
