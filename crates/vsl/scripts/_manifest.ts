// Append-only training-corpus manifest. One JSONL line per asset across
// all scrapers — the head trainer reads this to know what's available.
//
//   { "source": "unsplash" | "pexels",
//     "id":      string,
//     "path":    string,           // path relative to the manifest dir
//     "query":   string,
//     "width":   number,
//     "height":  number,
//     "kind":    "image" | "video",
//     "alt":     string | null,
//     "downloadedAt": number }

import { appendFileSync, mkdirSync } from "node:fs";
import { dirname, relative } from "node:path";

export type ManifestEntry = {
  source:       "unsplash" | "pexels";
  id:           string;
  path:         string;
  query:        string;
  width:        number;
  height:       number;
  kind:         "image" | "video";
  alt:          string | null;
  downloadedAt: number;
};

export class Manifest {
  constructor(private file: string) {
    mkdirSync(dirname(file), { recursive: true });
  }

  append(entry: ManifestEntry, manifestDir = dirname(this.file)) {
    const rel = relative(manifestDir, entry.path);
    const line = JSON.stringify({ ...entry, path: rel });
    appendFileSync(this.file, line + "\n", "utf8");
  }
}
