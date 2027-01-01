// Puts a release into the bucket of the download page:
//     node publish.mjs FOLDER
// FOLDER holds the finished files, and release.json with what the page says:
//     { "version": "0.0.4", "news": "WHATS NEW.txt",
//       "files": [{ "system": "Linux", "name": "lalia-linux-0.0.4.tar.gz", "how": "…" }] }
// The files go first, each under its SHA-256, and the page names them only when
// all are there. Older ones stay, for whoever is loading one right now.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

export async function publish(folder, put, print) {
  const { version, news, files } = JSON.parse(readFileSync(join(folder, "release.json"), "utf8"));
  if (!/^\d+\.\d+\.\d+$/.test(version) || !files.length) throw new Error("release.json names no version or no files.");
  const latest = { version, news: readFileSync(join(folder, news), "utf8"), files: [] };
  for (const { system, name, how } of files) {
    if (!/^[\w.-]{1,100}$/.test(name) || !name.includes(version)) throw new Error(`${name} is no name for ${version}.`);
    const path = join(folder, name);
    const sum = createHash("sha256");
    for await (const part of createReadStream(path)) sum.update(part);
    latest.files.push({ system, name, size: statSync(path).size, sha256: sum.digest("hex"), how });
  }
  for (const { name, sha256, size } of latest.files) {
    print(`${name}: ${size} bytes, SHA-256 ${sha256}`);
    put(`${sha256}-${name}`, join(folder, name), "application/octet-stream");
  }
  const own = mkdtempSync(join(tmpdir(), "publish-"));
  try {
    writeFileSync(join(own, "latest.json"), JSON.stringify(latest));
    put("latest.json", join(own, "latest.json"), "application/json");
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
