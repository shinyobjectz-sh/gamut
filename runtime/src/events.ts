// Event helpers a <gm-scene>'s inline <script> uses to hook into the
// playhead.
//
// The runtime fires two CustomEvents on every active scene container:
//
//   hf:ready  — once, when the scene mounts. Detail:
//                 { sceneId, fps, startMs, durationMs, frame: 0 }
//
//   hf:tick   — every rAF tick while the scene is active. Detail:
//                 { sceneId, fps, frame: localFrame, durationFrames }
//
// hf:ready is where the agent attaches GSAP / CSS / WebGL motion.
// hf:tick is for scrub-safe motion that needs explicit playhead
// awareness (rare; most authors just use GSAP timelines which advance
// off their own clock — see the caveat below).
//
// Caveat: GSAP runs on its own wall clock. When the gamut transport
// pauses, GSAP keeps ticking. Authors that need scrub-perfect rewind
// should drive their timeline manually off hf:tick rather than letting
// GSAP free-run.

export interface ReadyDetail {
  sceneId: string;
  fps: number;
  startMs: number;
  durationMs: number;
}

export interface TickDetail {
  sceneId: string;
  fps: number;
  frame: number;
  durationFrames: number;
}

/**
 * Register a callback that fires once when the scene with the given
 * id mounts. If sceneId is omitted, fires on every scene's hf:ready
 * (useful when an outer <script> handles multiple scenes).
 *
 * Returns an unsubscribe function.
 */
export function onReady(
  callbackOrSceneId: string | ((detail: ReadyDetail, target: Element) => void),
  maybeCallback?: (detail: ReadyDetail, target: Element) => void,
): () => void {
  const sceneId = typeof callbackOrSceneId === "string" ? callbackOrSceneId : null;
  const cb = (typeof callbackOrSceneId === "string"
    ? maybeCallback
    : callbackOrSceneId) as ((detail: ReadyDetail, target: Element) => void) | undefined;
  if (!cb) throw new Error("onReady requires a callback");

  const handler = (e: Event) => {
    const ce = e as CustomEvent<ReadyDetail>;
    if (sceneId && ce.detail.sceneId !== sceneId) return;
    cb(ce.detail, e.target as Element);
  };
  document.addEventListener("hf:ready", handler);
  return () => document.removeEventListener("hf:ready", handler);
}

/**
 * Register a callback that fires every rAF tick while the scene is
 * active. If sceneId is omitted, fires for every active scene.
 *
 * Returns an unsubscribe function.
 */
export function onTick(
  callbackOrSceneId: string | ((detail: TickDetail, target: Element) => void),
  maybeCallback?: (detail: TickDetail, target: Element) => void,
): () => void {
  const sceneId = typeof callbackOrSceneId === "string" ? callbackOrSceneId : null;
  const cb = (typeof callbackOrSceneId === "string"
    ? maybeCallback
    : callbackOrSceneId) as ((detail: TickDetail, target: Element) => void) | undefined;
  if (!cb) throw new Error("onTick requires a callback");

  const handler = (e: Event) => {
    const ce = e as CustomEvent<TickDetail>;
    if (sceneId && ce.detail.sceneId !== sceneId) return;
    cb(ce.detail, e.target as Element);
  };
  document.addEventListener("hf:tick", handler);
  return () => document.removeEventListener("hf:tick", handler);
}

/** Internal: dispatch hf:ready on a scene container. */
export function dispatchReady(target: Element, detail: ReadyDetail): void {
  target.dispatchEvent(new CustomEvent("hf:ready", { bubbles: true, detail }));
}

/** Internal: dispatch hf:tick on a scene container. */
export function dispatchTick(target: Element, detail: TickDetail): void {
  target.dispatchEvent(new CustomEvent("hf:tick", { bubbles: true, detail }));
}
