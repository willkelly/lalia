// Exercise the notice build hooks in the fixture's own working directory.
import { copyFileSync, rmSync, writeFileSync } from "node:fs";
import { archiveDeclaration, chunkModules, deployment, revision, sourceArchive, sourceLink, stamp,
  verifierInputs } from "../notices.mjs";

const source = revision();
const modules = chunkModules(new Map([
  ["index.js", ["entry.mjs", "node_modules/@cloudflare/vite-plugin/main.js", "\0rolldown/runtime.js",
    "\0virtual:cloudflare/worker-entry"]],
  ["assets/lazy.js", ["node_modules/app/node_modules/@cloudflare/vite-plugin/main.js"]],
]));
const worker = ".cloudflare/output/v1/workers/default";
// Like cf build, start without the previous revision's download.
rmSync(`${worker}/assets/source`, { recursive: true, force: true });
if (process.env.TEST_CREDIT === "1") modules["assets/lazy.js"].push("node_modules/zod/main.js");
const entry = `${worker}/bundle/index.js`;
let verifier;
if (process.env.TEST_VERIFIER === "1") {
  const wasm = process.env.LALIA_RECOVERY_WASM;
  verifier = verifierInputs(wasm).stamp;
  const asset = "assets/lalia_core-fixture.wasm";
  copyFileSync(wasm, `${worker}/bundle/${asset}`);
  modules["index.js"].push("recovery-entry.mjs");
  writeFileSync(`${worker}/worker.config.json`, JSON.stringify({
    assets: { runWorkerFirst: true }, env: { SOURCE: { type: "assets" } },
    exports: { Recovery: {} }, manifest: { modules: { [asset]: { type: "wasm" } } },
  }));
}
// Serve the fixture's actual archive so the release check can download it
// in Miniflare before it starts exercising registration.
const path = sourceLink(source, verifier);
const archive = sourceArchive(source, modules, verifier);
writeFileSync(entry, `
export class Registration {}
export default {
  async fetch(request, env) {
    if (new URL(request.url).pathname !== "${path}") {
      return new Response(null, { status: 404, headers: { "Cache-Control": "no-store" } });
    }
    const asset = await env.SOURCE.fetch(request);
    return new Response(asset.body, { status: asset.status, headers: {
      "Cache-Control": "public, max-age=31536000, immutable",
      "Content-Type": "application/gzip",
      "Content-Disposition": 'attachment; filename="${path.split("/").at(-1)}"',
      "X-Content-Type-Options": "nosniff",
    } });
  },
};
` + archiveDeclaration(archive));
writeFileSync(stamp, JSON.stringify(deployment(source, modules, verifier, archive)));
