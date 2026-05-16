// Public runtime entry point. Importing this module registers the
// gm-* custom-element family with the browser. Side-effect import:
//
//   <script type="module" src="https://unpkg.com/@work.books/gamut-runtime"></script>
//
// or, in a bundler:
//
//   import "@work.books/gamut-runtime";

import { GamutDoc } from "./elements/GamutDoc";
import { GmDataElement } from "./elements/DataElement";
import { injectRuntimeStyle } from "./style";

/**
 * Idempotent registration. Calling more than once is safe — the
 * customElements registry rejects duplicate definitions, so we guard.
 */
export function register(): void {
  if (typeof customElements === "undefined") return;
  injectRuntimeStyle();
  define("gm-doc", GamutDoc);
  // Each data element needs its own constructor — customElements
  // rejects sharing one class across multiple tag names.
  defineData("gm-asset");
  defineData("gm-composition");
  defineData("gm-timeline");
  defineData("gm-track");
  defineData("gm-clip");
  defineData("gm-scene");
  defineData("gm-audio");
  defineData("gm-shader");
  defineData("gm-adjustment");
  defineData("gm-include");
}

function define(name: string, ctor: CustomElementConstructor): void {
  if (customElements.get(name)) return;
  customElements.define(name, ctor);
}

function defineData(name: string): void {
  if (customElements.get(name)) return;
  // Fresh anonymous subclass so each tag gets a distinct constructor.
  customElements.define(name, class extends GmDataElement {});
}

// Auto-register on import. Authors can also call register() explicitly
// from their bundle entry if they prefer.
register();

export { GamutDoc, GmDataElement };
export { onReady, onTick } from "./events";
