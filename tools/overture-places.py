#!/usr/bin/env python3
"""Businesses of Israel from the Overture Maps Foundation's "places" theme (CDLA-Permissive-2.0).

Reads the newest release's GeoParquet files straight from Overture's public Azure mirror with
pyarrow (HTTP range requests; only the row groups whose bbox statistics touch Israel are fetched,
~150 MB of the 12 GB) and writes one compact JSON object per line, gzipped. The geocoder build
(src-tauri/src/geocode/overture.rs) decides what is kept, how it is named and categorised; this
tool only drops what is certainly a neighbouring country's.

    pip install pyarrow fsspec aiohttp
    python3 tools/overture-places.py <out.jsonl.gz> [--release 2026-12-16.0]

First line: {"release": "...", "count": N}. Then per place:
  id, n (name), nh / ne / na (Hebrew / English / Arabic name), c (basic category),
  t (taxonomy leaf), cf (confidence 0-1), st (operating status), p (phones), w (website),
  s (social page), a (address line), l (locality), cc (country), b (brand), ds (source datasets),
  x, y (lon, lat)
"""
import argparse
import gzip
import json
import re
import sys
import urllib.request
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor

import fsspec
import pyarrow.parquet as pq

BASE = "https://overturemapswestus2.blob.core.windows.net/release"
# paths::BBOX_ISRAEL
BBOX = (34.2, 29.4, 35.95, 33.4)
NEIGHBOURS = {"JO", "LB", "SY", "EG", "SA", "CY"}
COLUMNS = ["id", "names", "basic_category", "taxonomy", "confidence", "operating_status", "phones",
           "websites", "socials", "addresses", "brand", "sources", "bbox"]


def listing(query):
    out, marker = [], ""
    while True:
        url = f"{BASE}?restype=container&comp=list&maxresults=5000&{query}" + (f"&marker={marker}" if marker else "")
        root = ET.fromstring(urllib.request.urlopen(url, timeout=120).read())
        out.append(root)
        nm = root.find("NextMarker")
        if nm is None or not nm.text:
            return out
        marker = nm.text


def latest_release():
    vers = [p.find("Name").text.rstrip("/") for r in listing("delimiter=/") for p in r.iter("BlobPrefix")]
    vers = [v for v in vers if re.fullmatch(r"\d{4}-\d{2}-\d{2}\.\d+", v)]
    if not vers:
        raise SystemExit("no Overture release found")
    return max(vers, key=lambda v: [int(x) for x in re.split(r"[-.]", v)])


def read_file(name):
    """Rows of one parquet file inside the bbox, as dicts."""
    fs = fsspec.filesystem("https")
    rows = []
    with fs.open(f"{BASE}/{name}", block_size=4 << 20, cache_type="readahead") as fh:
        f = pq.ParquetFile(fh)
        md = f.metadata
        ix = {md.schema.column(i).path: i for i in range(md.num_columns)}
        groups = []
        for g in range(md.num_row_groups):
            rg = md.row_group(g)
            st = {k: rg.column(ix[f"bbox.{k}"]).statistics for k in ("xmin", "xmax", "ymin", "ymax")}
            if any(s is None or not s.has_min_max for s in st.values()):
                groups.append(g)
            elif (st["xmin"].min <= BBOX[2] and st["xmax"].max >= BBOX[0]
                  and st["ymin"].min <= BBOX[3] and st["ymax"].max >= BBOX[1]):
                groups.append(g)
        cols = [c for c in COLUMNS if c in f.schema_arrow.names]
        for g in groups:
            for r in f.read_row_group(g, columns=cols).to_pylist():
                b = r["bbox"]
                x, y = (b["xmin"] + b["xmax"]) / 2, (b["ymin"] + b["ymax"]) / 2
                if BBOX[0] <= x <= BBOX[2] and BBOX[1] <= y <= BBOX[3]:
                    rows.append((x, y, r))
    print(f"  {name.rsplit('/', 1)[-1][:10]}: {len(groups)} of {md.num_row_groups} row groups, {len(rows)} places", file=sys.stderr)
    return rows


def compact(x, y, r):
    names = r.get("names") or {}
    common = dict(names.get("common") or [])
    addr = (r.get("addresses") or [{}])[0] or {}
    cc = addr.get("country")
    if cc in NEIGHBOURS:
        return None
    name = (names.get("primary") or "").strip()
    if not name:
        return None
    tax = r.get("taxonomy") or {}
    brand = ((r.get("brand") or {}).get("names") or {}).get("primary")
    o = {
        "id": r["id"], "n": name, "nh": common.get("he"), "ne": common.get("en"), "na": common.get("ar"),
        "c": r.get("basic_category"), "t": tax.get("primary"),
        "cf": round(r.get("confidence") or 0, 2), "st": r.get("operating_status"),
        "p": [p for p in (r.get("phones") or []) if p][:2], "w": (r.get("websites") or [None])[0],
        "s": (r.get("socials") or [None])[0], "a": addr.get("freeform"), "l": addr.get("locality"),
        "cc": cc, "b": brand,
        "ds": sorted({s.get("dataset") for s in (r.get("sources") or []) if s.get("dataset")}),
        "x": round(x, 6), "y": round(y, 6),
    }
    return {k: v for k, v in o.items() if v not in (None, "", [])}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--release", default=None)
    args = ap.parse_args()
    release = args.release or latest_release()
    files = [b.find("Name").text for r in listing(f"prefix={release}/theme=places/type=place/") for b in r.iter("Blob")]
    files = [f for f in files if f.endswith(".parquet")]
    if not files:
        raise SystemExit(f"release {release}: no place files")
    print(f"Overture {release}: {len(files)} files", file=sys.stderr)
    with ThreadPoolExecutor(4) as ex:
        parts = list(ex.map(read_file, files))
    places = [c for part in parts for (x, y, r) in part if (c := compact(x, y, r))]
    if len(places) < 50_000:
        raise SystemExit(f"only {len(places)} places: refusing to write a partial file")
    places.sort(key=lambda p: p["id"])
    with gzip.open(args.out, "wt", encoding="utf-8", compresslevel=9) as f:
        f.write(json.dumps({"release": release, "count": len(places)}) + "\n")
        for p in places:
            f.write(json.dumps(p, ensure_ascii=False, separators=(",", ":")) + "\n")
    print(f"{args.out}: {len(places)} places of Overture {release}", file=sys.stderr)


if __name__ == "__main__":
    main()
