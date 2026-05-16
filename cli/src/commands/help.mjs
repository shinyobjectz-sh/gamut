export async function help() {
  console.log(`cw — gamut composition CLI

Usage: cw <verb> [args]

Read-only:
  init [name]              Scaffold a fresh composition directory.
  inspect <file.html>      Print the resolved timeline (frames + seconds).
  lint <file.html>         Structural validation — dangling refs, bad times,
                           schedule overflow, duplicate ids, missing files.
  preview <file.html>      Open the composition in a local dev server.

(Future, tracked in beads under wb-4nlm:
  trim / split / cut / concat / move      pure XML mutations
  verify                                   render-query in headless browser
  transcribe                               whisper wrapper
  render                                   render to MP4)

Each composition is a single .html file with <gm-*> custom elements.
See packages/gamut/README.md for the format overview.`);
  return 0;
}
