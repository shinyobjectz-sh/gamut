#!/usr/bin/env bash
# Bulk-ingest a list of clips. Walks a seed file (default
# tools/seed_clips.txt), one entry per line, calls tools/ingest.sh per
# entry. Resumable — clips already registered in Convex are skipped.
#
# Format: tab-separated, three columns
#
#   mode<TAB>arg<TAB>clipId
#
#   mode = "search" | "url" | "local"
#   arg  = pexels search query / URL / local file path
#   lines starting with `#` are comments
#
# Example seed_clips.txt entry:
#   search<TAB>talking head close up<TAB>seed-talking-1
#
# Worker must be running (tools/dev.sh start) so the extraction
# pipeline picks up each ingest.sh kick. The worker has a per-job
# mutex so jobs queue naturally; this script doesn't try to be
# cleverer about that — it just kicks them off.

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP="$ROOT/../colorwave-app"
APP_ENV="$APP/.env.local"
SEEDFILE="${1:-$ROOT/tools/seed_clips.txt}"

[[ -f "$APP_ENV" ]] || { echo "missing $APP_ENV"; exit 1; }
[[ -f "$SEEDFILE" ]] || { echo "missing seed file: $SEEDFILE"; exit 1; }

set -a; source "$APP_ENV"; set +a

echo "ingesting from $SEEDFILE"
echo

# Track what we've kicked + skipped so the summary at the end is clean.
n_kicked=0
n_skipped=0
n_failed=0

# Quick lookup: is this clipId already FULLY ingested? "Fully" =
# clip row exists AND analysisTiming.frameCount > 0 (worker finished
# extraction). A registered-but-empty row (worker registered the clip
# but hadn't run extraction yet, e.g. the queue got killed) returns
# *false* here so the batch retries it. Otherwise an interrupted run
# leaves the clip permanently unanalyzable until manual cleanup.
is_fully_ingested() {
  local cid="$1"
  local out
  out=$(cd "$APP" && npx --no-install convex run videoReframe:getClipStatus \
        "{\"clipId\":\"$cid\"}" 2>/dev/null || true)
  if [[ -z "$out" || "$out" == "null" ]]; then return 1; fi
  # crude grep for frameCount in the JSON; >0 means extraction finished
  echo "$out" | grep -qE '"frameCount"[[:space:]]*:[[:space:]]*[1-9]'
}

# Parse line-by-line. Skip blanks + comments. Tab-separated.
while IFS=$'\t' read -r mode arg clipId; do
  # strip CR, leading/trailing space
  mode="${mode%$'\r'}"
  mode="${mode#"${mode%%[![:space:]]*}"}"
  mode="${mode%"${mode##*[![:space:]]}"}"
  [[ -z "$mode" ]] && continue
  [[ "${mode:0:1}" == "#" ]] && continue
  if [[ -z "${arg:-}" || -z "${clipId:-}" ]]; then
    echo "  ! malformed line: mode=$mode  → skipping"
    n_failed=$((n_failed + 1))
    continue
  fi

  if is_fully_ingested "$clipId"; then
    echo "  ✓ $clipId (already ingested + extracted, skipping)"
    n_skipped=$((n_skipped + 1))
    continue
  fi

  echo
  echo "→ $clipId  ($mode)"
  if "$ROOT/tools/ingest.sh" "$mode" "$arg" "$clipId"; then
    n_kicked=$((n_kicked + 1))
  else
    echo "  ✗ ingest.sh failed for $clipId"
    n_failed=$((n_failed + 1))
  fi
done < "$SEEDFILE"

echo
echo "---"
echo "kicked: $n_kicked    skipped (already present): $n_skipped    failed: $n_failed"
echo
echo "Watch progress: tools/dev.sh logs"
echo "Visit library:  http://localhost:1420/#/library"
