// Scrape Pexels videos for the motion / tracking training corpus.
//
// Usage:
//   bun run scrape:pexels -- --query "person walking" --count 30
//   bun run scrape:pexels -- --queries queries.json --quality hd
//
// Pexels returns multiple files per video (sd / hd / 4k). We pick the
// smallest file ≥ the requested quality threshold to keep the corpus
// reasonable in size; head training works fine on HD.
//
// Output:
//   cache/training/pexels/<id>.mp4
//   cache/training/manifest.jsonl    (shared with scrape-unsplash)

import { writeFileSync, existsSync, mkdirSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { requireEnv } from "./_env";
import { Manifest, type ManifestEntry } from "./_manifest";

const here  = dirname(fileURLToPath(import.meta.url));
const ROOT  = resolve(here, "..");
const CACHE = resolve(ROOT, "cache/training/pexels");
const MANI  = resolve(ROOT, "cache/training/manifest.jsonl");

const API_KEY = requireEnv("PEXELS_API_KEY");

// ---------------------------------------------------------------------------

const args = process.argv.slice(2);
const arg = (name: string, fallback?: string) => {
  const i = args.indexOf(`--${name}`);
  if (i === -1) return fallback;
  return args[i + 1];
};

const DEFAULT_QUERIES = [
  "person talking",
  "interview close up",
  "two people conversation",
  "presenter speaking",
  "person walking outdoors",
  "athlete running",
  "speaker at conference",
];

const queriesArg = arg("queries");
const queries    = queriesArg
  ? JSON.parse(await Bun.file(queriesArg).text())
  : (arg("query") ? [arg("query")!] : DEFAULT_QUERIES);
const count      = parseInt(arg("count", "20")!, 10);
const perPage    = Math.min(15, count);
const quality    = arg("quality", "hd")!;             // sd | hd | uhd

// ---------------------------------------------------------------------------

mkdirSync(CACHE, { recursive: true });
const manifest = new Manifest(MANI);

type VideoFile = {
  id: number;
  quality: string;     // "hd" | "sd" | "uhd"
  width: number;
  height: number;
  link: string;
  file_type: string;
};

type Video = {
  id: number;
  width: number;
  height: number;
  duration: number;
  url: string;
  video_files: VideoFile[];
};

async function search(query: string, page: number): Promise<Video[]> {
  const url = new URL("https://api.pexels.com/videos/search");
  url.searchParams.set("query", query);
  url.searchParams.set("per_page", String(perPage));
  url.searchParams.set("page", String(page));

  const res = await fetch(url, { headers: { Authorization: API_KEY } });
  if (!res.ok) {
    throw new Error(`pexels ${res.status}: ${await res.text()}`);
  }
  const json = await res.json() as { videos: Video[] };
  return json.videos;
}

function pickFile(files: VideoFile[]): VideoFile | undefined {
  // Prefer the smallest file at or above the requested quality.
  const order = ["sd", "hd", "uhd"];
  const minRank = order.indexOf(quality);
  const eligible = files.filter(f => order.indexOf(f.quality) >= minRank
                                     && f.file_type === "video/mp4");
  eligible.sort((a, b) => (a.width * a.height) - (b.width * b.height));
  return eligible[0];
}

async function downloadOne(v: Video, query: string): Promise<void> {
  const out = resolve(CACHE, `${v.id}.mp4`);
  if (existsSync(out)) return;
  const file = pickFile(v.video_files);
  if (!file) {
    console.warn(`skip ${v.id}: no usable file_type`);
    return;
  }
  const res = await fetch(file.link);
  if (!res.ok) {
    console.warn(`skip ${v.id}: ${res.status}`);
    return;
  }
  const buf = new Uint8Array(await res.arrayBuffer());
  writeFileSync(out, buf);

  const entry: ManifestEntry = {
    source:       "pexels",
    id:           String(v.id),
    path:         out,
    query,
    width:        file.width,
    height:       file.height,
    kind:         "video",
    alt:          null,
    downloadedAt: Date.now(),
  };
  manifest.append(entry);
  process.stdout.write(".");
}

// ---------------------------------------------------------------------------

let total = 0;
for (const q of queries) {
  console.log(`\n→ ${q}`);
  const pages = Math.ceil(count / perPage);
  for (let p = 1; p <= pages; p++) {
    const vids = await search(q, p);
    if (vids.length === 0) break;
    for (const v of vids) {
      await downloadOne(v, q);
      total++;
    }
    // Pexels free tier: 200 req/hr — pace requests.
    await new Promise(r => setTimeout(r, 500));
  }
}
console.log(`\n\ndone — ${total} videos, manifest at ${MANI}`);
