// gamut preview <file.html> — open the composition in a local Vite dev
// server using Vite's Node API so we don't need to write a temp
// config file (which would hit module-resolution problems when the
// comp lives outside the workspace).

import { resolve, dirname, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync, readFileSync } from "node:fs";

const here = dirname(fileURLToPath(import.meta.url));

export async function preview(args) {
  const file = args[0];
  if (!file) {
    console.error("gamut preview: missing file argument (e.g. `gamut preview gamut.html`)");
    return 1;
  }
  const abs = resolve(process.cwd(), file);
  if (!existsSync(abs)) {
    console.error(`gamut preview: file not found: ${abs}`);
    return 1;
  }
  const compDir = dirname(abs);
  const compFile = basename(abs);
  const port = parsePortArg(args) ?? 5174;

  const workspaceRoot = findWorkspaceRoot(here) ?? resolve(here, "..", "..", "..", "..", "..");
  const runtimeSrc = resolve(workspaceRoot, "packages", "gamut", "runtime", "src");
  const hfSrc = resolve(workspaceRoot, "packages", "gamut", "hyperframes", "src");

  let createServer;
  try {
    ({ createServer } = await import("vite"));
  } catch (e) {
    console.error("gamut preview: vite is not installed. Run `bun install` at the workspace root.");
    return 1;
  }

  const server = await createServer({
    root: compDir,
    configFile: false,
    resolve: {
      alias: {
        "@work.books/gamut-runtime": resolve(runtimeSrc, "runtime.ts"),
        "@work.books/gamut-runtime/events": resolve(runtimeSrc, "events.ts"),
        "@work.books/gamut-runtime/parser": resolve(runtimeSrc, "parser.ts"),
        "@work.books/gamut-runtime/timeline": resolve(runtimeSrc, "timeline.ts"),
        "@work.books/gamut-runtime/lint": resolve(runtimeSrc, "lint.ts"),
        "@work.books/gamut-hyperframes": resolve(hfSrc, "index.ts"),
        "@work.books/gamut-hyperframes/ready": resolve(hfSrc, "ready.ts"),
        "@work.books/gamut-hyperframes/canvas": resolve(hfSrc, "canvas.ts"),
      },
    },
    server: {
      port,
      fs: { allow: [workspaceRoot, compDir] },
    },
  });
  await server.listen();
  const url = `http://localhost:${server.config.server.port}/${compFile}`;
  console.log(`gamut preview: ${url}`);
  console.log(`            (Ctrl-C to stop)`);

  return new Promise((resolveFn) => {
    const shutdown = async () => {
      await server.close();
      resolveFn(0);
    };
    process.on("SIGINT", shutdown);
    process.on("SIGTERM", shutdown);
  });
}

function parsePortArg(args) {
  const idx = args.findIndex((a) => a === "--port" || a === "-p");
  if (idx === -1) return null;
  const v = Number(args[idx + 1]);
  return Number.isFinite(v) ? v : null;
}

function findWorkspaceRoot(start) {
  let dir = start;
  for (let i = 0; i < 12; i++) {
    const candidate = resolve(dir, "package.json");
    if (existsSync(candidate)) {
      try {
        const pkg = JSON.parse(readFileSync(candidate, "utf8"));
        if (Array.isArray(pkg.workspaces)) return dir;
      } catch { /* skip */ }
    }
    const parent = resolve(dir, "..");
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}
