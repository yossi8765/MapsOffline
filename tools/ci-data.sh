#!/usr/bin/env bash
# Weekly ready-made data for MapsOffline, run by the scheduled GitLab pipeline (.gitlab-ci.yml).
#
# Builds every data component with the data CLI on Linux, exports one .mapsdata per component and
# uploads them with the data directory's manifest.json as generic package mapsdata/<date>. The app
# (src-tauri/src/data/prebuilt.rs) takes components from the newest package when they are recent,
# compatible and newer than what it has installed. Satellite = Sentinel-2 at the lowest detail
# (the govmap orthophoto is personal-use only and must not be published), re-encoded to WebP q80
# (~-38 %). Terrain = Mapterhorn's DEM cut to Israel (mirrored here: Mapterhorn is volunteer-run,
# no SLA). Trails come from the same OSM extract; minyanim from Nedarim Plus' public endpoints
# (credit "נדרים פלוס – פרויקט זמני תפילות הארצי"). Old packages are pruned.
set -uo pipefail

ROOT="${CI_PROJECT_DIR:-$(pwd)}"
D="$ROOT/ci-data"
OUT="$ROOT/ci-out"
# dated packages kept (per-component files); override with a CI variable
KEEP="${KEEP:-2}"
# one file with every component at a fixed address, for sharing a link that never changes
ALL_PKG="mapsdata-all"
ALL_FILE="MapsOffline-data.mapsdata"
mkdir -p "$D/downloads" "$OUT"

# The Tauri crate embeds the frontend at compile time; the CLI never uses it, a stub is enough.
mkdir -p "$ROOT/dist"
[ -f "$ROOT/dist/index.html" ] || echo '<!doctype html><title>MapsOffline</title>' > "$ROOT/dist/index.html"

echo "== building the data tool"
cd "$ROOT/src-tauri"
# No fat LTO here: the data tool only needs to be fast enough, the shared runner's time is limited.
cargo build --release --features cli --bin mapsoffline-data \
  --config 'profile.release.lto=false' --config 'profile.release.codegen-units=16' --config 'profile.release.opt-level=2' \
  || exit 1
BIN="$ROOT/src-tauri/target/release/mapsoffline-data"
cd "$ROOT"

# pmtiles CLI (Linux build) where the data tool looks for it
if [ ! -x "$D/downloads/pmtiles.exe" ]; then
  # authenticated when a token is there: the runners' shared IPs often exhaust GitHub's anonymous
  # API limit (2026-11-24: 403, so no map, world or terrain was built)
  AUTH=()
  [ -n "${GH_TOKEN:-}" ] && AUTH=(-H "Authorization: Bearer $GH_TOKEN")
  url=$(curl -fsSL --retry 3 "${AUTH[@]}" https://api.github.com/repos/protomaps/go-pmtiles/releases/latest \
    | jq -r '.assets[] | select(.name | test("Linux_x86_64\\.tar\\.gz$")) | .browser_download_url' | head -1)
  curl -fsSL "$url" | tar -xz -C "$D/downloads" pmtiles && mv "$D/downloads/pmtiles" "$D/downloads/pmtiles.exe"
fi

# Geofabrik refuses GitHub's runners at times (2026-11-24: connection refused, so no routing,
# search or trails). Then take the extract from the "osm-source" release (uploaded by hand from a
# machine that reaches Geofabrik); with Geofabrik unreachable the data tool keeps a complete
# local copy and reads its version from the PBF header.
PBF="$D/downloads/israel-and-palestine-latest.osm.pbf"
if [ "${GITHUB_ACTIONS:-}" = "true" ] && ! curl -fsSI -m 20 -o /dev/null https://download.geofabrik.de/asia/israel-and-palestine-latest.osm.pbf; then
  echo "::warning::download.geofabrik.de unreachable; using the osm-source release"
  gh release download osm-source -D "$D/downloads" --clobber \
    -p israel-and-palestine-latest.osm.pbf -p israel-and-palestine-latest.osm.pbf.meta.json \
    || echo "::warning::no osm-source release either"
  ls -la "$PBF" 2>/dev/null || true
fi
# The same for the Ministry of Transport's timetable (2026-12-20: connections timed out, so no
# transit and nothing was published): a complete local copy is used when the server is unreachable.
GTFS_OK=0
for _ in 1 2 3; do
  curl -fsSI -m 30 -o /dev/null https://gtfs.mot.gov.il/gtfsfiles/israel-public-transportation.zip && { GTFS_OK=1; break; }
  sleep 10
done
if [ "${GITHUB_ACTIONS:-}" = "true" ] && [ "$GTFS_OK" = 0 ]; then
  echo "::warning::gtfs.mot.gov.il unreachable; using the timetable of the osm-source release"
  gh release download osm-source -D "$D/downloads" --clobber \
    -p israel-public-transportation.zip -p israel-public-transportation.zip.meta.json \
    || echo "::warning::no mirrored timetable either"
fi

# Businesses of Overture Maps (tools/overture-places.py, ~5 min: only Israel's row groups of the
# newest release are read; the geocoder merges them, src-tauri/src/geocode/overture.rs). When
# pip or Overture's mirror is unreachable the data tool takes last week's copy from the
# published release; without either the index simply has no such businesses.
OV="$D/downloads/overture-places.jsonl.gz"
if python3 -m venv "$ROOT/ci-venv" && "$ROOT/ci-venv/bin/pip" install -q pyarrow fsspec aiohttp; then
  if "$ROOT/ci-venv/bin/python" tools/overture-places.py "$OV.new"; then
    mv "$OV.new" "$OV"
  else
    echo "::warning::Overture places not fetched; using the published copy"
    rm -f "$OV.new"
  fi
else
  echo "::warning::no Python environment for the Overture places; using the published copy"
fi

echo '{"satelliteSource":"sentinel","satelliteQuality":"low","usePrebuiltData":false}' > "$D/settings.json"

echo "== building the components"
"$BIN" --dir "$D" build --tiles --world --terrain --routing --geocode --transit --trails || echo "WARNING: some components failed"
"$BIN" --dir "$D" build --satellite || echo "WARNING: satellite failed"
# smaller imagery package: JPEG -> WebP quality 80 (cwebp from the "webp" apt package)
if command -v cwebp > /dev/null; then
  "$BIN" --dir "$D" webp-satellite --quality 80 || echo "WARNING: WebP re-encoding failed, the package keeps JPEG"
else
  echo "WARNING: cwebp not installed, the satellite package keeps JPEG"
fi
# weekly snapshot of the synagogue prayer times (~10-15 min of paced requests)
"$BIN" --dir "$D" build --minyanim || echo "WARNING: minyanim failed"
# areas a kohen must not pass (Tahara of Kohanim association, one request, ~1.5 MB)
"$BIN" --dir "$D" build --kohanim || echo "WARNING: kohanim failed"
"$BIN" --dir "$D" status || true

echo "== packing"
built=0
for c in tiles world satellite terrain routing geocode transit trails minyanim kohanim; do
  if "$BIN" --dir "$D" export "$OUT/$c.mapsdata" --only "$c"; then
    built=$((built + 1))
  else
    echo "skip $c (not built)"
    rm -f "$OUT/$c.mapsdata"
  fi
done
[ "$built" -gt 0 ] || { echo "nothing was built"; exit 1; }
cp "$D/manifest.json" "$OUT/manifest.json"
mkdir -p "$OUT/all"
"$BIN" --dir "$D" export "$OUT/all/$ALL_FILE" || echo "WARNING: combined package failed"
ls -la "$OUT" "$OUT/all"

# GitHub Actions (.github/workflows/data.yml): one release "data-latest" named "mapsdata <date>",
# replaced every week (src-tauri/src/data/prebuilt.rs reads it; GitHub keeps each file's SHA-256)
if [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  VERSION=$(date -u +%Y-%m-%d)
  REL=data-latest
  # The release is replaced as a whole and the app trusts a fresh one, so never publish one that
  # lacks a core component (2026-11-24: a Geofabrik outage + API limit left only transit and the
  # small parts, and the previous full release had already been deleted).
  for c in tiles routing geocode transit; do
    [ -f "$OUT/$c.mapsdata" ] || { echo "::error::$c was not built; keeping the published release"; exit 1; }
  done
  # Never go back in time: a mirrored source may be older than what is already published
  # (2026-12-20: the OSM mirror was of 23/11, the published data of 12/12).
  if gh release view "$REL" > /dev/null 2>&1; then
    rm -rf "$ROOT/ci-pub" && mkdir -p "$ROOT/ci-pub"
    gh release download "$REL" -D "$ROOT/ci-pub" --clobber -p manifest.json \
      || { echo "::error::cannot read the published manifest; keeping the published release"; exit 1; }
    python3 tools/ci-check-newer.py "$ROOT/ci-pub/manifest.json" "$OUT/manifest.json" \
      || { echo "::error::the new data is older than the published data; keeping the published release"; exit 1; }
  fi
  echo "== GitHub release $REL (mapsdata $VERSION)"
  # the Android 4.4 app (separate repository): its Mapsforge map, mirrored here (some content
  # filters block download.mapsforge.org), and all its data in one file for phones without internet
  A44="MapsOffline-android-4.4-data.zip"
  if curl -fsSL --retry 3 -o "$OUT/israel.map" https://download.mapsforge.org/maps/v5/asia/israel-and-palestine.map; then
    python3 tools/android44-data.py "$OUT/all/$A44" --map "$OUT/israel.map" \
      "$OUT/routing.mapsdata" "$OUT/geocode.mapsdata" "$OUT/transit.mapsdata" || { echo "WARNING: Android 4.4 data failed"; rm -f "$OUT/all/$A44"; }
  else
    echo "WARNING: the Mapsforge map could not be downloaded"
    rm -f "$OUT/israel.map"
  fi
  # Delta updates (src-tauri/src/data/delta.rs): patches from last week's packages (and the
  # earlier weeks' patches that chain on to this week's versions), listed in deltas.json, so an
  # app one to a few weeks behind downloads only what changed. Never holds back the release.
  PREV="$ROOT/ci-prev"
  rm -rf "$PREV" && mkdir -p "$PREV"
  pats=(-p manifest.json -p deltas.json -p '*.delta')
  for c in tiles world satellite terrain routing geocode transit trails minyanim kohanim; do pats+=(-p "$c.mapsdata"); done
  if gh release download "$REL" -D "$PREV" --clobber "${pats[@]}" 2>/dev/null || [ -f "$PREV/manifest.json" ]; then
    echo "== delta updates against the previous release"
    "$BIN" --dir "$D" delta publish "$PREV" "$OUT" 4 || { echo "::warning::delta updates failed"; rm -f "$OUT"/*.delta "$OUT/deltas.json"; }
  else
    echo "no previous release: no delta updates"
  fi
  rm -rf "$PREV"
  gh release delete "$REL" --yes --cleanup-tag 2>/dev/null || true
  files=("$OUT"/*.mapsdata)
  for f in "$OUT"/*.delta "$OUT/deltas.json"; do [ -f "$f" ] && files+=("$f"); done
  [ -f "$OUT/all/$ALL_FILE" ] && files+=("$OUT/all/$ALL_FILE")
  [ -f "$OUT/israel.map" ] && files+=("$OUT/israel.map")
  # the Overture extract the search index was built with (a build on a user's machine reads it)
  [ -f "$OV" ] && files+=("$OV")
  [ -f "$OUT/all/$A44" ] && files+=("$OUT/all/$A44")
  gh release create "$REL" --title "mapsdata $VERSION" --prerelease --latest=false \
    --notes "נתונים מוכנים מהבנייה השבועית ($VERSION). התוכנה מורידה אותם בעצמה; $ALL_FILE = כל הנתונים בקובץ אחד, להעברה למחשב בלי אינטרנט; $A44 = כל הנתונים של האפליקציה לאנדרואיד 4.4 בקובץ אחד, להעברה לטלפון בלי אינטרנט." \
    "${files[@]}" || { echo "release upload failed"; exit 1; }
  # manifest.json last: the app reads it to decide, so it must only appear once the files are there
  gh release upload "$REL" "$OUT/manifest.json" || { echo "manifest upload failed"; exit 1; }
  echo "done"
  exit 0
fi

if [ -z "${CI_JOB_TOKEN:-}" ]; then
  echo "not in CI: packages left in $OUT"
  exit 0
fi

VERSION=$(date -u +%Y-%m-%d-%H%M)
API="$CI_API_V4_URL/projects/$CI_PROJECT_ID/packages"
echo "== uploading mapsdata/$VERSION"
# manifest.json last: the app reads it to decide, so it must only appear once the files are there
for f in "$OUT"/*.mapsdata "$OUT/manifest.json"; do
  [ -f "$f" ] || continue
  curl -fsS --retry 3 -H "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file "$f" "$API/generic/mapsdata/$VERSION/$(basename "$f")" \
    || { echo "upload of $f failed"; exit 1; }
  echo
done

if [ -f "$OUT/all/$ALL_FILE" ]; then
  echo "== uploading $ALL_PKG/latest/$ALL_FILE (fixed link)"
  curl -fsS --retry 3 -H "JOB-TOKEN: $CI_JOB_TOKEN" --upload-file "$OUT/all/$ALL_FILE" "$API/generic/$ALL_PKG/latest/$ALL_FILE"     || { echo "upload of the combined package failed"; exit 1; }
  echo
  # the link serves the newest upload; remove the previous ones so they do not pile up
  pid=$(curl -fsS -H "JOB-TOKEN: $CI_JOB_TOKEN" "$API?package_name=$ALL_PKG&package_type=generic" | jq -r '.[] | select(.version=="latest") | .id' | head -1)
  if [ -n "$pid" ]; then
    curl -fsS -H "JOB-TOKEN: $CI_JOB_TOKEN" "$API/$pid/package_files?per_page=100"       | jq -r 'sort_by(.created_at) | .[:-1][] | .id' | while read -r fid; do
          curl -fsS -X DELETE -H "JOB-TOKEN: $CI_JOB_TOKEN" "$API/$pid/package_files/$fid" && echo "deleted old combined file $fid" || echo "could not delete old combined file $fid"
        done
  fi
fi

echo "== pruning old packages (keeping $KEEP)"
curl -fsS -H "JOB-TOKEN: $CI_JOB_TOKEN" "$API?package_name=mapsdata&order_by=created_at&sort=desc&per_page=50" \
  | jq -r "[.[] | select(.name==\"mapsdata\")] | .[$KEEP:][] | .id" | while read -r id; do
      curl -fsS -X DELETE -H "JOB-TOKEN: $CI_JOB_TOKEN" "$API/$id" && echo "deleted package $id" || echo "could not delete package $id"
    done
echo "done"
