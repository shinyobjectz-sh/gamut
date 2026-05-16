// Scrape Unsplash photos for the still-image training corpus.
//
// Usage:
//   bun run scrape:unsplash -- --query "portrait" --count 200
//   bun run scrape:unsplash -- --queries queries.json
//
// Default queries cover the high-value categories for primary-subject and
// face-detection heads: portraits, conversations, two-people, and crowds.
//
// Output:
//   cache/training/unsplash/<id>.jpg
//   cache/training/manifest.jsonl    (one line per downloaded asset)

import { writeFileSync, existsSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { requireEnv } from "./_env";
import { Manifest, type ManifestEntry } from "./_manifest";

const here   = dirname(fileURLToPath(import.meta.url));
const ROOT   = resolve(here, "..");
const CACHE  = resolve(ROOT, "cache/training/unsplash");
const MANI   = resolve(ROOT, "cache/training/manifest.jsonl");

const ACCESS_KEY = requireEnv("UNSPLASH_ACCESS_KEY");

// ---------------------------------------------------------------------------
// CLI parsing — minimal, no deps
// ---------------------------------------------------------------------------

const args = process.argv.slice(2);
const arg = (name: string, fallback?: string) => {
  const i = args.indexOf(`--${name}`);
  if (i === -1) return fallback;
  return args[i + 1];
};

const DEFAULT_QUERIES = [
  "portrait",
  "people talking",
  "two people conversation",
  "interview",
  "presenter speaking",
  "group of people",
  "podcast",
  "meeting room",
];

const queriesArg  = arg("queries");
const queries     = queriesArg
  ? JSON.parse(await Bun.file(queriesArg).text())
  : (arg("query") ? [arg("query")!] : DEFAULT_QUERIES);
const count       = parseInt(arg("count", "60")!, 10);   // per query
const perPage     = Math.min(30, count);

// ---------------------------------------------------------------------------

mkdirSync(CACHE, { recursive: true });
const manifest = new Manifest(MANI);

type SearchHit = {
  id:    string;
  alt_description: string | null;
  width: number;
  height: number;
  urls:  { full: string; regular: string };
};

async function search(query: string, page: number): Promise<SearchHit[]> {
  const url = new URL("https://api.unsplash.com/search/photos");
  url.searchParams.set("query", query);
  url.searchParams.set("per_page", String(perPage));
  url.searchParams.set("page", String(page));
  url.searchParams.set("orientation", "landscape");

  const res = await fetch(url, {
    headers: { Authorization: `Client-ID ${ACCESS_KEY}` },
  });
  if (!res.ok) {
    throw new Error(`unsplash ${res.status}: ${await res.text()}`);
  }
  const json = await res.json() as { results: SearchHit[] };
  return json.results;
}

async function downloadOne(hit: SearchHit, query: string): Promise<void> {
  const out = resolve(CACHE, `${hit.id}.jpg`);
  if (existsSync(out)) return;                         // skip duplicates
  const res = await fetch(hit.urls.regular);
  if (!res.ok) {
    console.warn(`skip ${hit.id}: ${res.status}`);
    return;
  }
  const buf = new Uint8Array(await res.arrayBuffer());
  writeFileSync(out, buf);

  const entry: ManifestEntry = {
    source:       "unsplash",
    id:           hit.id,
    path:         out,
    query,
    width:        hit.width,
    height:       hit.height,
    kind:         "image",
    alt:          hit.alt_description,
    downloadedAt: Date.now(),
  };
  manifest.append(entry);
  process.stdout.write(".");
}

// ---------------------------------------------------------------------------

let totalSaved = 0;
for (const q of queries) {
  console.log(`\n→ ${q}`);
  const pages = Math.ceil(count / perPage);
  for (let p = 1; p <= pages; p++) {
    const hits = await search(q, p);
    if (hits.length === 0) break;
    for (const hit of hits) {
      await downloadOne(hit, q);
      totalSaved++;
    }
    // Unsplash demo tier: 50 req/hr — pace requests politely.
    await new Promise(r => setTimeout(r, 250));
  }
}
console.log(`\n\ndone — ${totalSaved} images, manifest at ${MANI}`);
