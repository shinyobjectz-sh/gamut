// gamut init [name] — scaffold a new gamut composition directory.
//
// Copies templates/default into <cwd>/<name>/, substitutes __NAME__
// placeholders, creates empty assets/ and scenes/ subdirectories.

import { mkdir, copyFile, readFile, writeFile, readdir, stat } from "node:fs/promises";
import { existsSync } from "node:fs";
import { resolve, join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const TEMPLATE_DIR = resolve(here, "..", "..", "templates", "default");

export async function init(args) {
  const name = sanitiseName(args[0]) ?? "gamut-composition";
  const target = resolve(process.cwd(), name);
  if (existsSync(target)) {
    console.error(`gamut init: '${name}' already exists at ${target}`);
    return 1;
  }
  await mkdir(target, { recursive: true });
  await mkdir(join(target, "assets"), { recursive: true });
  await mkdir(join(target, "scenes"), { recursive: true });
  await copyTemplate(TEMPLATE_DIR, target, name);
  console.log(`gamut init: created ${name}/`);
  console.log("  - gamut.html   the composition");
  console.log("  - styles.css   visual identity (yours to edit)");
  console.log("  - assets/      drop media here");
  console.log("  - scenes/      external scene .html files (optional — scenes can stay inline)");
  console.log("");
  console.log(`Next: cd ${name} && gamut preview gamut.html`);
  return 0;
}

async function copyTemplate(src, dst, name) {
  const entries = await readdir(src);
  for (const entry of entries) {
    const sPath = join(src, entry);
    const dPath = join(dst, entry);
    const s = await stat(sPath);
    if (s.isDirectory()) {
      await mkdir(dPath, { recursive: true });
      await copyTemplate(sPath, dPath, name);
    } else if (isTextFile(entry)) {
      const text = await readFile(sPath, "utf8");
      await writeFile(dPath, text.replaceAll("__NAME__", name), "utf8");
    } else {
      await copyFile(sPath, dPath);
    }
  }
}

function isTextFile(filename) {
  return /\.(html?|css|js|mjs|cjs|md|json|txt|svg)$/i.test(filename);
}

function sanitiseName(raw) {
  if (!raw) return null;
  // Keep alphanumerics, dashes, underscores. No path separators.
  const cleaned = raw.replace(/[^a-zA-Z0-9_-]/g, "-").replace(/-+/g, "-").replace(/^-|-$/g, "");
  return cleaned.length > 0 ? cleaned : null;
}
