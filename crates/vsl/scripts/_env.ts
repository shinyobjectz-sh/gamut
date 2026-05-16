// Shared env loader for the scraper scripts. Looks for `.env.local` in the
// worker dir first, then falls back to the colorwave-app's `.env.local`
// (which is where the keys actually live in this monorepo).
//
// Usage:
//   import { requireEnv } from "./_env";
//   const key = requireEnv("PEXELS_API_KEY");

import { readFileSync, existsSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

const candidates = [
  resolve(here, "../.env.local"),
  resolve(here, "../.env"),
  resolve(here, "../../colorwave-app/.env.local"),
];

for (const path of candidates) {
  if (!existsSync(path)) continue;
  const text = readFileSync(path, "utf8");
  for (const line of text.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#") || !trimmed.includes("=")) continue;
    const eqIdx = trimmed.indexOf("=");
    const key   = trimmed.slice(0, eqIdx).trim();
    const value = trimmed.slice(eqIdx + 1).trim().replace(/^["']|["']$/g, "");
    if (process.env[key] !== undefined) continue; // existing env wins
    process.env[key] = value;
  }
}

export function requireEnv(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`missing env: ${name}`);
  return v;
}

export function optionalEnv(name: string, fallback = ""): string {
  return process.env[name] ?? fallback;
}
