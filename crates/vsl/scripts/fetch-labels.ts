// Pull labeling-studio output from Convex for offline training.
//
// Usage:
//   bun run fetch:labels                         # default: subject_pick
//   bun run fetch:labels -- --kind crop_grade
//   bun run fetch:labels -- --kind scene_tag
//
// Hits the worker-secret endpoint /reframe/export-labels which joins
// reframeLabels with reframeClips. Saves JSONL to:
//   cache/training/labels-<kind>.jsonl

import { writeFileSync, mkdirSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { requireEnv, optionalEnv } from "./_env";

const here   = dirname(fileURLToPath(import.meta.url));
const ROOT   = resolve(here, "..");
const OUTDIR = resolve(ROOT, "cache/training");

const SITE_URL      = requireEnv("VITE_CONVEX_SITE_URL");
const WORKER_SECRET = optionalEnv("REFRAME_WORKER_SECRET", "dev-shared-secret");

const args = process.argv.slice(2);
const arg = (name: string, fallback?: string) => {
  const i = args.indexOf(`--${name}`);
  return i === -1 ? fallback : args[i + 1];
};

const kind = arg("kind", "subject_pick")!;
if (!["subject_pick", "crop_grade", "scene_tag"].includes(kind)) {
  console.error(`bad --kind: ${kind}`);
  process.exit(1);
}

const url = new URL("/reframe/export-labels", SITE_URL);
url.searchParams.set("kind", kind);

console.log(`fetching ${url} …`);
const res = await fetch(url, {
  headers: { "x-reframe-worker-secret": WORKER_SECRET },
});
if (!res.ok) {
  console.error(`HTTP ${res.status}: ${await res.text()}`);
  process.exit(1);
}
const body = await res.text();
const lines = body.split("\n").filter((l) => l.trim());

mkdirSync(OUTDIR, { recursive: true });
const out = resolve(OUTDIR, `labels-${kind}.jsonl`);
writeFileSync(out, lines.join("\n") + "\n");
console.log(`saved ${lines.length} labels → ${out}`);
