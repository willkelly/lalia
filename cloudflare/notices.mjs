import { execFileSync } from "node:child_process";
import { hash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, isAbsolute, join, relative, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { gunzipSync, gzipSync } from "node:zlib";

export const stamp = ".cloudflare/worker-build.json";
const output = ".cloudflare/output";
const bundle = "v1/workers/default/bundle/";
const assetsDir = "v1/workers/default/assets";
const notices = ".cloudflare/notices";
// The Cloudflare entry imports export-types even though production tree-shakes it.
const generated = new Map([
  ["\0rolldown/runtime.js", {
    origin: "node_modules/rolldown", file: "virtual/rolldown-runtime.js",
    generatorSHA256: "e5ef1ab3b4afc524d793f7320aa77139394c5ee9bc7250fda9f05474f6ec0f28",
  }],
  ["\0virtual:cloudflare/worker-entry", {
    origin: "node_modules/@cloudflare/vite-plugin", file: "virtual/cloudflare-worker-entry.js",
    generatorSHA256: "e4fe10cc85b0fefa884afb904e0a4a3bb4ca43d24d88cbd3605e28855db93e0f",
  }],
  ["\0virtual:cloudflare/export-types", {
    origin: "node_modules/@cloudflare/vite-plugin", file: "virtual/cloudflare-export-types.js",
    generatorSHA256: "ac559af64663192f9e5e713a8dc765752fdfea418c66b69db63cedbe5111406f",
  }],
]);
const git = (...args) => execFileSync("git", args, { encoding: "utf8", stdio: "pipe" });
const json = path => JSON.parse(readFileSync(path, "utf8"));
const digest = path => hash("sha256", readFileSync(path));

const overridesFile = "virtual/overrides.json";
function virtualSources() {
  const overrides = json(overridesFile);
  if (!overrides || typeof overrides !== "object" || Array.isArray(overrides)) {
    throw new Error(`Expected a file-to-SHA-256 map in ${overridesFile}`);
  }
  const sources = {};
  for (const [id, { origin, file, generatorSHA256 }] of generated) {
    const overridden = Object.hasOwn(overrides, file);
    const sha256 = digest(file);
    if (sha256 !== (overridden ? overrides[file] : generatorSHA256)) {
      throw new Error(`Unreviewed virtual source: ${file}. Declare its exact SHA-256 in ${overridesFile}.`);
    }
    delete overrides[file];
    sources[id] = { origin, file: `cloudflare/${file}`, generatorSHA256, sha256,
      mode: overridden ? "overridden" : "pinned" };
  }
  if (Object.keys(overrides).length) throw new Error(`Unknown virtual source in ${overridesFile}`);
  return sources;
}

// Check the original even when overridden. Never publish or log captured code.
export function virtualInputs() {
  const sources = virtualSources();
  const seen = new Set();
  return {
    transform(code, id) {
      if (!id.startsWith("\0")) return;
      const input = generated.get(id);
      if (!input) throw new Error("Unknown virtual Worker input. Review its source before bundling.");
      if (hash("sha256", code) !== input.generatorSHA256) {
        throw new Error(`Unexpected generator output for ${input.file}`);
      }
      seen.add(id);
      if (sources[id].mode === "overridden") {
        const bytes = readFileSync(input.file);
        if (hash("sha256", bytes) !== sources[id].sha256) throw new Error(`Changed override: ${input.file}`);
        return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
      }
    },
    check() {
      for (const [id, { file }] of generated) {
        if (!seen.has(id)) throw new Error(`Missing generated Worker input: ${file}`);
      }
    },
  };
}

// Local development and builds from exported trees need not have a clean commit.
export function revision() {
  try {
    if (git("rev-parse", "--show-prefix").trim() === "cloudflare/" &&
        !git("status", "--porcelain", "--untracked-files=normal")) {
      return git("rev-parse", "--verify", "HEAD").trim();
    }
  } catch {
    // No verifiable Git checkout.
  }
  return null;
}

function releaseName(source, verifier) {
  return `lalia-${verifier ? "recovery-" : ""}worker-${source}`;
}

export function sourceLink(source, verifier) {
  return source ? `/source/${releaseName(source, verifier)}-src.tar.gz` : null;
}

// Only the isolated source build emits the index. A bare Wasm file is a
// development input. Never take a source path or an extra file from it.
export function verifierInputs(wasm) {
  if (!isAbsolute(wasm) || !wasm.endsWith("/lalia_core.wasm")) throw new Error("Expected an absolute verifier path.");
  const dir = dirname(wasm);
  const metadata = readFileSync(join(dir, "index.json"));
  const index = JSON.parse(metadata);
  const paths = readFileSync("../tool/recovery-files", "utf8").trimEnd().split("\n");
  if (!isDeepStrictEqual(paths, Object.keys(index.inputs)) ||
      paths.some(path => path.startsWith("/") || !/^[\w./-]+$/.test(path) || path.includes("..") ||
        index.inputs[path] !== digest(`../${path}`))) throw new Error("Changed recovery verifier inputs.");
  const bytes = readFileSync(wasm);
  if (index.wasmSHA256 !== hash("sha256", bytes) || WebAssembly.Module.imports(new WebAssembly.Module(bytes)).length) {
    throw new Error("Expected the exact import-free recovery verifier.");
  }
  const rekey = readFileSync(join(dir, "lalia_rekey.wasm"));
  if (index.rekeySHA256 !== hash("sha256", rekey) || WebAssembly.Module.imports(new WebAssembly.Module(rekey)).length) {
    throw new Error("Expected the exact import-free browser rekey module.");
  }
  const cargo = new Map();
  function add(name, sha) {
    const path = join(dir, name);
    if (!lstatSync(path).isFile() || cargo.has(name)) throw new Error(`Invalid verifier input: ${name}`);
    const bytes = readFileSync(path);
    if (hash("sha256", bytes) !== sha) throw new Error(`Changed verifier input: ${name}`);
    cargo.set(name, bytes);
  }
  for (const { archive, sha256 } of index.packages) {
    if (!/^[\w.+-]+\.crate$/.test(archive)) throw new Error("Unexpected verifier package.");
    add(archive, sha256);
  }
  if (!cargo.size) throw new Error("Missing verifier dependencies.");
  add("RUST-NOTICES.txt", index.noticesSHA256);
  cargo.set("index.json", metadata);
  return { paths, cargo, stamp: { wasmSHA256: index.wasmSHA256, indexSHA256: hash("sha256", metadata) } };
}

function checkedVerifier(stamp) {
  if (!stamp) return;
  const verifier = verifierInputs(process.env.LALIA_RECOVERY_WASM);
  if (!isDeepStrictEqual(stamp, verifier.stamp)) throw new Error("Verifier changed since build.");
  return verifier;
}

function outputHashes() {
  const hashes = {};
  for (const path of readdirSync(output, { recursive: true }).sort()) {
    const file = `${output}/${path}`;
    const info = lstatSync(file);
    if (info.isDirectory()) continue;
    if (!info.isFile()) throw new Error(`Unexpected Worker output: ${path}`);
    hashes[path.replaceAll(sep, "/")] = digest(file);
  }
  return hashes;
}

// Capture all chunks, including lazy imports and re-export stubs without maps.
export function chunkModules(chunks) {
  const modules = {};
  for (const chunk of [...chunks.keys()].sort()) {
    modules[chunk] = chunks.get(chunk).map(id =>
      isAbsolute(id) ? relative(".", id).replaceAll(sep, "/") : id).sort();
  }
  return modules;
}

export function deployment(source, modules, verifier, archive) {
  const sourceURL = sourceLink(source, verifier);
  const file = `${output}/${assetsDir}${sourceURL}`;
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, archive);
  return { source, sourceURL, lockSHA256: digest("package-lock.json"),
    outputSHA256: outputHashes(), modules, verifier };
}

export function readBuild({ allowDevelopment = false, reportSize = false } = {}) {
  const build = json(stamp);
  const source = revision();
  if (allowDevelopment && source === null && build === null) return null;
  if (!build?.source || build.source !== source || build.sourceURL !== sourceLink(source, build.verifier)) {
    throw new Error("Build and collect from the same clean Git commit.");
  }
  const files = outputHashes();
  if (build.lockSHA256 !== digest("package-lock.json") ||
      JSON.stringify(build.outputSHA256) !== JSON.stringify(files)) {
    throw new Error("Worker output or lockfile changed since build.");
  }
  const expected = new Set(["v1/config.json", "v1/workers/default/worker.config.json"]);
  const config = json(`${output}/v1/workers/default/worker.config.json`);
  if (!isDeepStrictEqual(config.assets, { runWorkerFirst: true }) ||
      !isDeepStrictEqual(config.env?.SOURCE, { type: "assets" })) {
    throw new Error("Worker must handle requests before its source asset.");
  }
  const download = assetsDir + build.sourceURL;
  expected.add(download);
  if (files[download] && lstatSync(`${output}/${download}`).size > 25 * 1024 * 1024) {
    throw new Error("Worker source exceeds the 25 MiB static asset limit.");
  }
  if (!!config.exports?.Recovery !== !!build.verifier) throw new Error("Recovery export requires verifier provenance.");
  if (build.verifier) {
    const assets = config.manifest?.modules ?? {};
    const [asset] = Object.keys(assets);
    if (Object.keys(assets).length !== 1 || !/^assets\/lalia_core-[\w-]+\.wasm$/.test(asset) ||
        assets[asset].type !== "wasm" || files[bundle + asset] !== build.verifier.wasmSHA256 ||
        !build.modules["index.js"]?.includes("recovery-entry.mjs")) {
      throw new Error("Worker must include exactly the reviewed Wasm verifier.");
    }
    expected.add(bundle + asset);
  }
  for (const [chunk, inputs] of Object.entries(build.modules)) {
    if (!chunk.endsWith(".js") || !inputs.length) throw new Error(`Unaccounted chunk: ${chunk}`);
    expected.add(bundle + chunk);
    if (files[bundle + chunk + ".map"]) expected.add(bundle + chunk + ".map");
  }
  if (!build.modules["index.js"] || expected.symmetricDifference(new Set(Object.keys(files))).size) {
    throw new Error("Worker metadata does not cover the Build Output.");
  }
  // Estimate using the actual deployable modules, not maps or config.
  // Leave space for dependency growth and differences in compression.
  let bytes = 0;
  for (const file of expected) {
    if (file.endsWith(".js") || file.endsWith(".wasm")) bytes += gzipSync(readFileSync(`${output}/${file}`)).length;
  }
  const margin = 10 * 1024 * 1024 - bytes;
  const summary = `Worker gzip estimate: ${bytes} bytes; ${margin} bytes free against 10 MiB (paid plan).`;
  if (margin < 512 * 1024) {
    throw new Error(`${summary} Require at least 512 KiB free before deploying.`);
  }
  if (reportSize) console.log(summary);
  return build;
}

function inputs(modules, tracked) {
  const packages = new Map();
  const virtual = {};
  for (const id of Object.values(modules).flat()) {
    let path;
    if (generated.has(id)) {
      path = generated.get(id).origin;
      virtual[id] = path;
    } else if (id.startsWith("node_modules/")) {
      // Preserve nested installs even when two copies have the same name.
      const match = /^(.*node_modules\/(?:@[^/]+\/)?[^/]+)\//.exec(id);
      if (!match || id.split("/").includes("..")) throw new Error(`Unknown npm input: ${id}`);
      path = match[1];
    } else {
      if (!tracked.has(id.replace(/\?raw$/, ""))) throw new Error(`Untracked or unknown Worker input: ${id}`);
      continue;
    }
    if (!packages.has(path)) packages.set(path, new Set([`${path}/package.json`]));
    if (id.startsWith("node_modules/")) packages.get(path).add(id);
  }
  if (!packages.size) throw new Error("No npm inputs in Worker metadata.");
  return { packages, virtual };
}

// Use the exact npm ci download. Never repack the installation or fetch at release time.
function cachedArchive(path, integrity) {
  const sha = Buffer.from(integrity.slice(7), "base64");
  if (sha.length !== 64 || integrity !== `sha512-${sha.toString("base64")}`) {
    throw new Error(`Expected a locked SHA-512 for ${path}`);
  }
  const hex = sha.toString("hex");
  const cache = process.env.npm_config_cache || process.env.NPM_CONFIG_CACHE || join(homedir(), ".npm");
  const file = join(cache, "_cacache/content-v2/sha512", hex.slice(0, 2), hex.slice(2, 4), hex.slice(4));
  let bytes;
  try {
    bytes = readFileSync(file);
  } catch (cause) {
    throw new Error(`Missing npm archive for ${path}. Use the same cache as npm ci.`, { cause });
  }
  if (hash("sha512", bytes) !== hex) throw new Error(`npm archive integrity mismatch: ${path}`);
  return { archive: `${hex}.tgz`, bytes };
}

// The pure notices check has only Node and Git. Read the locked packages'
// regular ustar members in memory; reject extensions rather than guessing
// their effects on names or sizes. Never extract paths from a dependency.
function packageFiles(path, bytes) {
  const tar = gunzipSync(bytes);
  const members = new Map();
  let offset = 0;
  while (tar[offset]) {
    const header = tar.subarray(offset, offset + 512);
    const name = header.toString("utf8", 0, 100).replace(/\0+$/, "");
    const size = header.toString("ascii", 124, 136).replace(/[ \0]+$/, "");
    const [root, ...parts] = name.split("/");
    const file = `${path}/${parts.join("/")}`;
    if (header[156] !== 0x30 || header.toString("ascii", 257, 263) !== "ustar\0" || header[345] ||
        root !== "package" || !parts.length || /[\\\0]/.test(name) || parts.some(s => !s || s === "." || s === "..") ||
        !/^[0-7]+$/.test(size) || members.has(file)) {
      throw new Error(`Unexpected npm archive member in ${path}: ${name}`);
    }
    const length = parseInt(size, 8);
    offset += 512;
    members.set(file, tar.subarray(offset, offset + length));
    offset += Math.ceil(length / 512) * 512;
  }
  if (offset + 1024 > tar.length || tar.subarray(offset).some(byte => byte !== 0)) {
    throw new Error(`Unexpected npm archive ending: ${path}`);
  }
  return members;
}

// These packages also have a LICENSE. Don't silently lose the additional
// credits on a version change or let them replace the package's own terms.
const moduleCredits = new Map([
  ["@hexagon/base64", "1.1.28"],
  ["@noble/ciphers", "2.5.0"],
  ["pvutils", "1.2.0"],
  ["zod", "4.6.6"],
]);

function review(modules) {
  const tracked = new Set(git("ls-files", "-z").split("\0"));
  const { packages, virtual } = inputs(modules, tracked);
  const lock = json("package-lock.json").packages;
  const missing = [];
  const entries = [];
  const archives = new Map();
  const index = [];
  const text = ["Lalia registration Worker — third-party npm notices"];
  for (const path of [...packages.keys()].sort()) {
    const pkg = lock[path];
    const name = path.split("node_modules/").at(-1);
    const installed = json(`${path}/package.json`);
    if (!pkg?.version || !pkg.integrity || !pkg.license || installed.name !== name ||
        installed.version !== pkg.version || installed.license !== pkg.license) {
      throw new Error(`Missing or inconsistent package metadata: ${path}`);
    }
    const label = `${name}@${pkg.version}`;
    text.push(`\n=== ${label} (${pkg.license}) — ${path} ===`);
    const { archive, bytes } = cachedArchive(path, pkg.integrity);
    const members = packageFiles(path, bytes);
    const notice = /^(licen[cs]e|copying|copyright|notice|third[-_ ]?party)/i;
    const files = readdirSync(path).filter(file => notice.test(file)).sort().map(file => `${path}/${file}`);
    const locked = [...members.keys()].filter(file => {
      const name = file.slice(path.length + 1);
      return !name.includes("/") && notice.test(name);
    }).sort();
    if (!isDeepStrictEqual(files, locked)) throw new Error(`Installed notices differ from locked npm archive: ${path}`);
    for (const file of [...packages.get(path), ...files]) {
      const member = members.get(file);
      if (!member || !lstatSync(file).isFile() || !member.equals(readFileSync(file))) {
        throw new Error(`Installed file differs from locked npm archive: ${file}`);
      }
    }
    archives.set(archive, bytes);
    index.push({ path, name, version: pkg.version, integrity: pkg.integrity, archive });
    const supplement = `notice-supplements/${label}.txt`;
    if (moduleCredits.has(name) && (moduleCredits.get(name) !== pkg.version || !tracked.has(supplement))) {
      throw new Error(`Review module credits for ${label}: expected tracked ${supplement}`);
    }
    const licensed = files.some(file => /\/(licen[cs]e|copying)[^/]*$/i.test(file));
    if (tracked.has(supplement)) files.push(supplement);
    if (!licensed && (moduleCredits.has(name) || !tracked.has(supplement))) {
      missing.push(label);
      text.push("REVIEW: missing license text");
    }
    for (const file of files) {
      if (!lstatSync(file).isFile()) throw new Error(`Expected a notice file: ${file}`);
      const data = file === supplement ? readFileSync(file) : members.get(file);
      const content = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(data);
      if (!content.trim()) throw new Error(`Empty notice: ${file}`);
      text.push(`\n--- ${file} ---\n${content}`);
    }
    entries.push({ name, path, version: pkg.version, integrity: pkg.integrity, license: pkg.license, files });
  }
  if (!tracked.has(overridesFile)) throw new Error(`Untracked ${overridesFile}`);
  for (const { origin, file } of generated.values()) {
    if (!packages.has(origin) || !tracked.has(file)) throw new Error(`Missing generated source or origin: ${file}`);
  }
  const generatedSources = virtualSources();
  archives.set("index.json", JSON.stringify({ generated: generatedSources, packages: index }, null, 2) + "\n");
  return { generated: virtual, generatedSources, packages: entries, missing, text: text.join("\n") + "\n", archives };
}

// A tracked script can contain local settings too. Review each new path
// for anonymous publication, including tests and notice supplements.
const recoveryVectors = "doc/vectors/recovery-service.json";
const publicSources = new Set([
  "LICENSE",
  "cloudflare/.gitignore",
  "cloudflare/README.md",
  "cloudflare/account-client.js",
  "cloudflare/account.css",
  "cloudflare/account.html",
  "cloudflare/account.mjs",
  "cloudflare/account.test.mjs",
  "cloudflare/auth.mjs",
  "cloudflare/auth.test.mjs",
  "cloudflare/check-runtime.mjs",
  "cloudflare/cloudflare.config.ts",
  "cloudflare/deploy.env.example",
  "cloudflare/deploy.mjs",
  "cloudflare/enroll.mjs",
  "cloudflare/entry.mjs",
  "cloudflare/http.mjs",
  "cloudflare/limits.mjs",
  "cloudflare/mail.mjs",
  "cloudflare/mail.test.mjs",
  "cloudflare/migrations/0001_auth.sql",
  "cloudflare/migrations/0002_reset_mail.sql",
  "cloudflare/migrations/0003_discord_sign_in.sql",
  "cloudflare/migrations/0007_discord_role.sql",
  "cloudflare/notice-supplements/@cloudflare/vite-plugin@2.0.3.txt",
  ...Array.from(moduleCredits, ([name, version]) => `cloudflare/notice-supplements/${name}@${version}.txt`),
  "cloudflare/notices.mjs",
  "cloudflare/notices.test.mjs",
  "cloudflare/package-lock.json",
  "cloudflare/package.json",
  "cloudflare/password.mjs",
  "cloudflare/proof.mjs",
  "cloudflare/recovery-authority.mjs",
  "cloudflare/recovery-authority.test.mjs",
  "cloudflare/recovery-coordinator.mjs",
  "cloudflare/recovery-coordinator.test.mjs",
  "cloudflare/recovery-device.mjs",
  "cloudflare/recovery-device.test.mjs",
  "cloudflare/recovery-enrollment.mjs",
  "cloudflare/recovery-enrollment.test.mjs",
  "cloudflare/recovery-entry.mjs",
  "cloudflare/recovery-migrations/0004_recovery.sql",
  "cloudflare/recovery-migrations/0005_native_login.sql",
  "cloudflare/recovery-migrations/0006_native_directory.sql",
  "cloudflare/recovery-migrations/0008_relay_directory.sql",
  "cloudflare/recovery-migrations/0009_service_directory.sql",
  "cloudflare/recovery-migrations/0010_relay_removals.sql",
  "cloudflare/recovery-object.mjs",
  "cloudflare/recovery-policy.mjs",
  "cloudflare/recovery-policy.test.mjs",
  "cloudflare/recovery-proof.mjs",
  "cloudflare/recovery-proof.test.mjs",
  "cloudflare/recovery-router.mjs",
  "cloudflare/recovery-store.mjs",
  "cloudflare/recovery-store.test.mjs",
  "cloudflare/recovery-wasm.mjs",
  "cloudflare/recovery-wasm.test.mjs",
  "cloudflare/registration.mjs",
  "cloudflare/registration.test.mjs",
  "cloudflare/registry-client.mjs",
  "cloudflare/rekey.mjs",
  "cloudflare/tests/account-browser.mjs",
  "cloudflare/tests/migrations.mjs",
  "cloudflare/tests/notice-fixture.mjs",
  "cloudflare/tests/passkey-runtime.mjs",
  "cloudflare/tests/rebuild.mjs",
  "cloudflare/tests/recovery-bundle.mjs",
  "cloudflare/tests/recovery-d1.mjs",
  "cloudflare/tests/recovery-load.mjs",
  "cloudflare/tests/recovery-peer.mjs",
  "cloudflare/tests/recovery-profiles.mjs",
  "cloudflare/tests/recovery-runtime.mjs",
  "cloudflare/tests/recovery-sign-in.mjs",
  "cloudflare/tests/recovery-storage.mjs",
  "cloudflare/tests/recovery-worker.mjs",
  "cloudflare/tests/runtime.mjs",
  "cloudflare/tests/scratch.mjs",
  "cloudflare/virtual/.gitattributes",
  "cloudflare/virtual/cloudflare-export-types.js",
  "cloudflare/virtual/cloudflare-worker-entry.js",
  "cloudflare/virtual/overrides.json",
  "cloudflare/virtual/rolldown-runtime.js",
  "cloudflare/vite.config.ts",
  "cloudflare/worker.mjs",
  recoveryVectors,
]);

// Extras come from the actual chunks, never a previous build or its settings.
function archive(source, { text, archives }, verifier) {
  const remaining = new Set(verifier?.paths);
  const paths = ["LICENSE", "cloudflare/", recoveryVectors, ...remaining];
  const files = git("-C", "..", "ls-tree", "-rz", source, "--", ...paths).split("\0").filter(Boolean);
  for (const file of files) {
    const path = file.slice(file.indexOf("\t") + 1);
    if (!file.startsWith("100")) {
      throw new Error(`Worker source must be a regular file: ${JSON.stringify(path)}`);
    }
    if (!remaining.delete(path) && !publicSources.has(path)) {
      throw new Error(`Refusing to publish unreviewed Worker source ${JSON.stringify(path)}. ` +
        "Review it for public download before adding it to publicSources in cloudflare/notices.mjs.");
    }
  }
  if (remaining.size) throw new Error("Missing tracked verifier sources.");
  const dir = mkdtempSync(join(tmpdir(), "worker-source-"));
  try {
    const add = (name, data) => {
      const file = join(dir, name);
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, data);
      return `--add-file=${file}`;
    };
    const prefix = `${releaseName(source, verifier)}/`;
    const cargo = verifier ? [`--prefix=${prefix}cargo/`,
      ...[...verifier.cargo].map(([name, data]) => add(`cargo/${name}`, data))] : [];
    const tar = execFileSync("git", ["-C", "..", "-c", "tar.umask=0022", "-c", "core.autocrlf=false",
      "-c", "core.attributesFile=/dev/null", "archive", "--format=tar", `--prefix=${prefix}npm/`,
      ...[...archives].map(([name, data]) => add(name, data)), ...cargo, `--prefix=${prefix}`,
      add("THIRD-PARTY.txt", text), source, "--", ...paths], { maxBuffer: 20 * 1024 * 1024 });
    return gzipSync(tar, { level: 9 });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export function sourceArchive(source, modules, verifier) {
  return archive(source, review(modules), checkedVerifier(verifier));
}

export function archiveDeclaration(bytes) {
  return `\nconst __LALIA_SOURCE_SHA256__ = "${hash("sha256", bytes)}";\n`;
}

function collect(build) {
  const { text, archives, ...details } = review(build.modules);
  const verifier = checkedVerifier(build.verifier);
  const bytes = archive(build.source, { text, archives }, verifier);
  const entry = readFileSync(`${output}/${bundle}index.js`, "utf8");
  const archiveSHA256 = hash("sha256", bytes);
  if (!details.missing.length && (!entry.includes(archiveDeclaration(bytes)) ||
      build.outputSHA256[assetsDir + build.sourceURL] !== archiveSHA256)) {
    throw new Error("Worker source asset or notices changed. Rebuild from the clean commit.");
  }
  const manifest = { ...build, archiveSHA256, ...details };
  return {
    missing: details.missing,
    files: {
      [`${notices}/SOURCE.json`]: JSON.stringify(manifest, null, 2) + "\n",
      [`${notices}/THIRD-PARTY.txt`]: text,
      ...verifier && { [`${notices}/RUST-NOTICES.txt`]: verifier.cargo.get("RUST-NOTICES.txt") },
      [`.cloudflare${build.sourceURL}`]: bytes,
    },
  };
}

if (import.meta.main) {
  const check = process.argv[2] === "--check";
  if (process.argv.length !== (check ? 3 : 2)) throw new Error("Usage: node notices.mjs [--check]");
  const { files, missing } = collect(readBuild());
  if (!check) {
    mkdirSync(notices, { recursive: true });
    mkdirSync(".cloudflare/source", { recursive: true });
  }
  for (const [path, data] of Object.entries(files)) {
    if (!check) writeFileSync(path, data);
    else if (!readFileSync(path).equals(Buffer.from(data))) throw new Error(`Stale notices: ${path}`);
  }
  if (missing.length) {
    console.error(`Review missing license text in ${notices}: ${missing.join(", ")}`);
    process.exitCode = 1;
  }
}
