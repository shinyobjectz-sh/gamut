// Mount + unmount a <gm-scene> into the viewport.
//
// Scenes carry either inline HTML (children of <gm-scene>) or a src=
// pointing at an external HTML file. Either way, we create a positioned
// container inside the viewport, drop the scene markup into it, then
// fire hf:ready so the scene's <script> can attach motion. The runtime
// re-executes any <script> tags in the scene markup (HTML parsers
// don't run scripts injected via innerHTML — we recreate them).

import { dispatchReady, dispatchTick } from "./events";
import type { ResolvedScene } from "./types";

export interface SceneMount {
  el: HTMLElement;
  scene: ResolvedScene;
  cleanup(): void;
}

export interface SceneMountContext {
  viewport: HTMLElement;
  fps: number;
  baseUrl: string | null;
  /** Z-index for this track's items. */
  zIndex: number;
}

export async function mountScene(
  scene: ResolvedScene,
  ctx: SceneMountContext,
): Promise<SceneMount> {
  const el = document.createElement("div");
  el.className = "gm-scene-mount";
  el.dataset.sceneId = scene.id;
  el.style.position = "absolute";
  el.style.inset = "0";
  el.style.zIndex = String(ctx.zIndex);
  if (scene.class) el.classList.add(...scene.class.split(/\s+/).filter(Boolean));
  if (scene.style) el.setAttribute("style", el.getAttribute("style") + ";" + scene.style);
  ctx.viewport.appendChild(el);

  // Fill content. Inline HTML wins (it's already in the DOM as the
  // gm-scene's children — but we use the parser-extracted string so
  // the original element stays hidden); src= triggers a fetch.
  if (scene.inlineHtml) {
    el.innerHTML = scene.inlineHtml;
    executeScripts(el);
  } else if (scene.src) {
    try {
      const url = resolveUrl(scene.src, ctx.baseUrl);
      const res = await fetch(url);
      if (res.ok) {
        const html = await res.text();
        el.innerHTML = html;
        executeScripts(el);
      } else {
        el.textContent = `[scene fetch failed: ${url} → ${res.status}]`;
      }
    } catch (e) {
      el.textContent = `[scene fetch error: ${e instanceof Error ? e.message : String(e)}]`;
    }
  }

  const startMs = (scene.startFrame / ctx.fps) * 1000;
  const durationFrames = scene.endFrame - scene.startFrame;
  const durationMs = (durationFrames / ctx.fps) * 1000;
  // Microtask gap so the scene's <script> finishes registering its
  // onReady handlers before we fire the event.
  await Promise.resolve();
  dispatchReady(el, {
    sceneId: scene.id,
    fps: ctx.fps,
    startMs,
    durationMs,
  });

  return {
    el,
    scene,
    cleanup() {
      el.remove();
    },
  };
}

/** Fire hf:tick on the mount with the current local frame. */
export function tickScene(mount: SceneMount, globalFrame: number, fps: number): void {
  const local = globalFrame - mount.scene.startFrame;
  if (local < 0) return;
  const durationFrames = mount.scene.endFrame - mount.scene.startFrame;
  dispatchTick(mount.el, {
    sceneId: mount.scene.id,
    fps,
    frame: local,
    durationFrames,
  });
}

/**
 * Re-execute any <script> tags inside an element. Necessary because
 * scripts injected via innerHTML don't run.
 */
function executeScripts(root: Element): void {
  const scripts = Array.from(root.querySelectorAll("script"));
  for (const old of scripts) {
    const fresh = document.createElement("script");
    // Copy attributes (type, src, async, defer, …)
    for (const attr of Array.from(old.attributes)) {
      fresh.setAttribute(attr.name, attr.value);
    }
    fresh.textContent = old.textContent;
    old.parentNode?.replaceChild(fresh, old);
  }
}

function resolveUrl(src: string, base: string | null): string {
  if (!base) return src;
  try {
    return new URL(src, new URL(base, window.location.href)).toString();
  } catch {
    return src;
  }
}
