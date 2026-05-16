#!/usr/bin/env bash
# Ingest a clip into the VSL pipeline. Three forms:
#
#   tools/ingest.sh search "interview talking head" demo-interview
#       Pull the top hit for that search term from Pexels, download to
#       cache/training/pexels/, kick the full extraction pipeline.
#
#   tools/ingest.sh url https://example.com/clip.mp4 demo-myclip
#       Same but from an arbitrary URL.
#
#   tools/ingest.sh local /abs/path/to/file.mp4 demo-myclip
#       Use a local file for extraction and copy it into the app samples.
#
# Worker must be running (`tools/dev.sh start`).

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$ROOT/../../../.." && pwd)"
APP="$REPO_ROOT/app"
APP_ENV="$APP/.env.local"
CACHE="$ROOT/cache/training/pexels"
# Where the Vite dev server static-serves video files. The labeling
# UI plays /samples/<clipId>.mp4 in a <video> element, so we must
# drop a copy here for the browser to find.
STATIC="$APP/static/samples"
mkdir -p "$CACHE" "$STATIC"
[[ -f "$APP_ENV" ]] || { echo "missing $APP_ENV"; exit 1; }
set -a; source "$APP_ENV"; set +a

mode="${1:-}"; arg="${2:-}"; clip_id="${3:-}"
[[ -z "$mode" || -z "$arg" || -z "$clip_id" ]] && {
  echo "usage: $0 {search|url|local} <arg> <clipId>" >&2
  exit 1
}

SECRET="${REFRAME_WORKER_SECRET:-dev-shared-secret}"
WORKER="${REFRAME_WORKER_ADDR:-127.0.0.1:8787}"

case "$mode" in
  search)
    [[ -n "${PEXELS_API_KEY:-}" ]] || { echo "PEXELS_API_KEY missing"; exit 1; }
    echo "searching Pexels for: $arg"
    # Top result, prefer ≤720p HD so analysis cost stays bounded.
    META=$(curl -s "https://api.pexels.com/videos/search?query=$(python3 -c "import urllib.parse,sys;print(urllib.parse.quote(sys.argv[1]))" "$arg")&per_page=5&size=medium" \
      -H "Authorization: $PEXELS_API_KEY")
    URL=$(echo "$META" | python3 -c "
import json,sys
d = json.load(sys.stdin)
videos = d.get('videos', [])
if not videos: print(''); sys.exit()
v = videos[0]
files = sorted(v['video_files'], key=lambda f: f.get('height') or 9999)
hd = [f for f in files if (f.get('height') or 0) <= 720]
print((hd[-1] if hd else files[-1])['link'])
")
    [[ -n "$URL" ]] || { echo "no results"; exit 1; }
    echo "  → $URL"
    DEST="$CACHE/$clip_id.mp4"
    curl -sL "$URL" -o "$DEST"
    echo "  saved $(ls -lh "$DEST" | awk '{print $5}') → $DEST"
    SOURCE_PATH="$DEST"
    ;;
  url)
    DEST="$CACHE/$clip_id.mp4"
    echo "downloading $arg …"
    curl -sL "$arg" -o "$DEST"
    SOURCE_PATH="$DEST"
    ;;
  local)
    [[ -f "$arg" ]] || { echo "no such file: $arg"; exit 1; }
    SOURCE_PATH="$arg"
    ;;
  *) echo "unknown mode: $mode"; exit 1 ;;
esac

# Drop a browser-playable copy at /samples/<clipId>.mp4 so the
# labeling UI's <video> element can load it. Keep this as a real file:
# app builds must not depend on symlinks to machine-local VSL caches.
cp "$SOURCE_PATH" "$STATIC/$clip_id.mp4"
echo "  static-served at /samples/$clip_id.mp4"

echo
echo "kicking full extraction for clip=$clip_id …"
RESP=$(curl -s -X POST "http://$WORKER/extract" \
  -H "x-reframe-worker-secret: $SECRET" \
  -H "Content-Type: application/json" \
  -d "{\"clipId\":\"$clip_id\",\"sourcePath\":\"$SOURCE_PATH\",\"features\":true,\"audio\":false,\"heads\":true,\"clip\":true,\"aesthetic\":true,\"pose\":true,\"flow\":true,\"depth\":true,\"focus\":true,\"faceRec\":true,\"audioSignals\":true}")
echo "  $RESP"
echo
echo "watch progress: tools/dev.sh logs"
echo "view result   : http://localhost:1420/#/label?clip=$clip_id"
