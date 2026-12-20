#!/usr/bin/env python3
"""Exit 1 when a component of the new manifest.json is older than the published one.

usage: ci-check-newer.py <published manifest.json> <new manifest.json>   (see ci-data.sh)
Versions: "OSM 2026-12-12 #4977 g7.1" (routing, geocode, trails),
"Sat, 12 Dec 2026 17:30:23 GMT t3" (transit)."""
import json
import re
import sys
from email.utils import parsedate_to_datetime


def key(component, version):
    if component == "transit":
        m = re.match(r"(.+ GMT)", version or "")
        return parsedate_to_datetime(m.group(1)).strftime("%Y-%m-%d %H:%M:%S") if m else None
    m = re.match(r"OSM (\d{4}-\d\d-\d\d)", version or "")
    return m.group(1) if m else None


published, new = ({k: v.get("version") for k, v in json.load(open(f, encoding="utf-8"))["components"].items()} for f in sys.argv[1:3])
older = False
for c in ("routing", "geocode", "trails", "transit"):
    a, b = key(c, published.get(c)), key(c, new.get(c))
    print(f"{c}: published {published.get(c)} | new {new.get(c)}")
    if a and b and b < a:
        print(f"{c} is OLDER than the published one")
        older = True
sys.exit(1 if older else 0)
