// Puts a release into the bucket of the download page:
//     node publish.mjs FOLDER
// FOLDER holds the finished files, and release.json with what the page says:
//     { "version": "0.0.4", "news": "WHATS NEW.txt",
//       "files": [{ "system": "Linux", "name": "lalia-linux-0.0.4.tar.gz", "how": "…" }],
//       "updates": ["lalia-linux-0.0.4.tar.gz"] }
// With updates, the folder also holds the signed object release.txt.
// The files go first, each under its SHA-256, and the page names them only when
// all are there. Older ones stay, for whoever is loading one right now.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

// Only the app's verifier reads a manifest. Use the public keys of this
// checkout, never a key list supplied by the folder being uploaded.
function verify(input) {
  return execFileSync("guix", ["time-machine", "-C", "channels.scm", "--", "shell", "-m", "manifest.scm", "--",
    "cargo", "run", "--offline", "--locked", "--quiet", "-p", "lalia-release",
    "--bin", "verify-release", "--", "backend/release/keys.txt"],
    { cwd: resolve(import.meta.dirname, ".."), input, encoding: "utf8" });
}

export async function publish(folder, put, print, check = verify) {
  const { version, news, files, updates = [] } = JSON.parse(readFileSync(join(folder, "release.json"), "utf8"));
  if (!/^\d+\.\d+\.\d+$/.test(version) || !files.length) throw new Error("release.json names no version or no files.");
  const latest = { version, news: readFileSync(join(folder, news), "utf8"), files: [] };
  async function describe(name) {
    if (!/^[\w.-]{1,100}$/.test(name) || !name.includes(version)) throw new Error(`${name} is no name for ${version}.`);
    const path = join(folder, name);
    const sum = createHash("sha256");
    for await (const part of createReadStream(path)) sum.update(part);
    return { name, size: statSync(path).size, sha256: sum.digest("hex") };
  }
  for (const { system, name, how } of files) {
    latest.files.push({ system, ...await describe(name), how });
  }
  const archives = [];
  for (const name of updates) {
    if (!name.endsWith(".tar.gz")) throw new Error("An update must be a tar.gz file.");
    archives.push(latest.files.find(file => file.name === name) ?? await describe(name));
  }
  let signed;
  const path = join(folder, "release.txt");
  if (archives.length || existsSync(path)) {
    if (statSync(path).size > 65536) throw new Error("Oversized release.txt.");
    signed = readFileSync(path);
    const [checkedVersion, ...expected] = check(signed).trimEnd().split("\n");
    const actual = archives.map(({ size, sha256 }) => `${size} ${sha256}`);
    if (!archives.length || checkedVersion !== version || expected.sort().join("\n") !== actual.sort().join("\n")) {
      throw new Error("The update files or version do not match release.txt.");
    }
  }
  for (const { name, sha256, size } of latest.files) {
    print(`${name}: ${size} bytes, SHA-256 ${sha256}`);
    await put(`${sha256}-${name}`, join(folder, name), "application/octet-stream");
  }
  for (const { name, sha256 } of archives) {
    await put(`${sha256}-update`, join(folder, name), "application/octet-stream");
  }
  const own = mkdtempSync(join(tmpdir(), "publish-"));
  try {
    if (signed) {
      writeFileSync(join(own, "release.txt"), signed);
      await put("release.txt", join(own, "release.txt"), "application/octet-stream");
    }
    writeFileSync(join(own, "latest.json"), JSON.stringify(latest));
    await put("latest.json", join(own, "latest.json"), "application/json");
  } finally {
    rmSync(own, { recursive: true });
  }
  print(`The page shows version ${version}.`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const tool = join(import.meta.dirname, "node_modules/.bin/cf");
  await publish(resolve(process.argv[2]), (key, file, type) => execFileSync(tool, ["r2", "objects", "put", key,
    "--bucket-name=lalia-releases", `--content-type=${type}`, `--file=${file}`], { cwd: "/", stdio: ["ignore", "ignore", "inherit"] }),
  console.log);
}
