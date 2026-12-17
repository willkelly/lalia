import { cloudflare } from "@cloudflare/vite-plugin";
import { existsSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { defineConfig } from "vite";
import { archiveDeclaration, chunkModules, deployment, revision, sourceArchive, sourceLink, stamp,
  verifierInputs, virtualInputs } from "./notices.mjs";

const chunks = new Map<string, string[]>();
const recovery = process.env.RECOVERY_SERVICE && process.env.LALIA_RECOVERY_WASM;
const source = recovery && !existsSync(join(dirname(recovery), "index.json")) ? null : revision();
const verifier = recovery && source ? verifierInputs(recovery).stamp : undefined;
const virtual = virtualInputs();

export default defineConfig(({ command }) => ({
  // Leave room for the verifier and its corresponding source in the
  // compressed Worker upload. The source is appended after rendering.
  ...recovery && { build: { minify: true } },
  resolve: { alias: recovery ? { "lalia-recovery.wasm": resolve(recovery) } : {} },
  define: { __LALIA_SOURCE_URL__: JSON.stringify(command === "build" ? sourceLink(source, verifier) : null) },
  plugins: [cloudflare(), {
    name: "worker-notices",
    apply: "build",
    // generateBundle runs on the Worker environment, buildApp on the builder.
    sharedDuringBuild: true,
    buildStart() {
      rmSync(stamp, { force: true });
    },
    transform: virtual.transform,
    generateBundle(_options, bundle) {
      for (const output of Object.values(bundle)) {
        if (output.type === "chunk") {
          chunks.set(output.fileName, Object.keys(output.modules));
        }
      }
      // Append after rendering, once the full input set is known, without
      // moving mapped lines. Only the final output gets hashed below.
      const entry = bundle["index.js"];
      if (entry?.type === "chunk") {
        virtual.check();
        if (source) entry.code += archiveDeclaration(sourceArchive(source, chunkModules(chunks), verifier));
      }
    },
    // After Cloudflare has written both configs. Keep the stamp out of the upload.
    buildApp: {
      order: "post",
      handler() {
        const build = source && source === revision() ? deployment(source, chunkModules(chunks), verifier) : null;
        writeFileSync(stamp, JSON.stringify(build));
      },
    },
  }],
}));
