//! Geocoder index builder: OSM PBF -> SQLite (+FTS5).
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use osmpbf::{BlobDecode, BlobReader, Element, ElementReader};
use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{PointDistance, RTree, RTreeObject, AABB};
use rusqlite::{params, Connection};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

use super::info::{charging_line, first_value, phone_key, PoiInfo};
use super::norm::{canon, canon_tokens, housenumber_key, index_tokens, spell_fold, tokens, tri_key};
use crate::types::{ProgressFn, ProgressPhase};

pub const SCHEMA_VERSION: &str = "3";
/// Builder revision (same file format): 1 = data.gov.il points of interest, 2 = numbered roads
/// indexed as streets "כביש N", 3 = POI opening hours / kosher flag / thinning minzoom, official
/// street synonyms (data.gov.il) and the trigram index of street keys. Part of the manifest
/// version so a new revision shows up as an available update. Additions only: an app of an
/// older revision still reads the file, and this app still reads older files (see `Caps`).
/// 4 = POI details (`pois.info`: phone, website, address, brand, operator, wikipedia, charging
/// details), unnamed POIs of useful kinds (springs, toilets, defibrillators …), landmarks
/// (squares, attractions) as places, alternative / brand names and phones in the search index,
/// OSM `addr:interpolation` ways (`addresses.src` = 1), the energy ministry fuel register and
/// offline Wikipedia summaries (`wiki`, `wiki_qid`).
/// 5 = regional councils (admin_level 8 boundary relations) as places of kind `region`.
/// 6 = towns from municipal boundaries (admin_level 8) before the nearest town centre.
/// 7 = no churches / mosques, untagged Hebrew-named places of worship as synagogues,
/// enforcement cameras (`speed_camera`, `red_light_camera`) and cellular antennas
/// (`antenna:active`, `antenna:planned`, data.gov.il).
/// 8 = businesses of Overture Maps (`overture.rs`: lawyers, clinics, shops, tradesmen … with
/// phone and address; `meta.overture` = the release).
pub const BUILD_REV: u32 = 8;
thread_local! {
    /// cos(reference latitude) for the flat-earth distances of one build (the build runs on one
    /// thread; countries are built concurrently on different threads). Israel: cos(31.5°).
    static COS_LAT_TL: std::cell::Cell<f64> = const { std::cell::Cell::new(0.8526) };
}
#[allow(non_snake_case)]
fn COS_LAT() -> f64 {
    COS_LAT_TL.with(|c| c.get())
}

// ------------------------------------------------------------------ tag classification

#[derive(Default, Clone)]
struct Names {
    he: String,
    en: String,
    ar: String,
}

impl Names {
    fn primary(&self) -> &str {
        if !self.he.is_empty() {
            &self.he
        } else if !self.en.is_empty() {
            &self.en
        } else {
            &self.ar
        }
    }
    fn all(&self) -> [&str; 3] {
        [&self.he, &self.en, &self.ar]
    }
}

struct Roles {
    names: Names,
    place: Option<(&'static str, i64)>,
    street: bool,
    addr: Option<(String, String)>, // (housenumber, street)
    addr_city: Option<String>,
    poi: Option<&'static str>, // category key index; value stored in poi_val
    poi_val: String,
    /// OSM `opening_hours` (points of interest only).
    hours: String,
    /// `diet:kosher` = yes / only.
    kosher: bool,
    /// Route numbers of a numbered road ("6", "1;20" -> ["1", "20"]): indexed as streets named
    /// "כביש N" so "כביש 6" can be searched (most stretches of national roads have no name).
    road_refs: Vec<String>,
    /// Details of a POI / landmark (phone, website, brand, wikipedia …).
    info: PoiInfo,
    /// Other names to index (official / alternative / old / short names, brand, operator, phone).
    alt: String,
}

fn road_highway(v: &str) -> bool {
    matches!(v, "motorway" | "trunk" | "primary" | "secondary" | "tertiary")
}

/// The numeric route numbers in a `ref` tag ("1;20", "6", "443"); anything else (letters,
/// "כביש 6 (מנהרה)") is ignored.
fn numeric_refs(v: &str) -> Vec<String> {
    v.split(';')
        .map(str::trim)
        .filter(|r| !r.is_empty() && r.len() <= 4 && r.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}
fn has_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

const POI_KEYS: [&str; 12] = [
    "amenity",
    "shop",
    "tourism",
    "leisure",
    "railway",
    "public_transport",
    "aeroway",
    "historic",
    "natural",
    "office",
    "healthcare",
    "emergency",
];

/// Categories worth keeping without a name: found by category ("ברזייה", "דפיברילטור") and shown
/// on the map layer.
const NAMELESS_OK: &[&str] = &["spring", "viewpoint", "toilets", "drinking_water", "shelter", "defibrillator", "playground", "camp_site", "charging_station", "atm", "speed_camera", "red_light_camera"];

/// `amenity=shelter` kinds that are not a protected space (bus stops, picnic roofs …).
const SHELTER_SKIP: &[&str] = &[
    "public_transport",
    "picnic_shelter",
    "weather_shelter",
    "lean_to",
    "basic_hut",
    "sun_shelter",
    "field_shelter",
    "rock_shelter",
    "changing_rooms",
    "gazebo",
    "pavilion",
];

fn poi_ok(idx: usize, v: &str) -> bool {
    match idx {
        0 => !matches!(
            v,
            "bench" | "waste_basket" | "parking_space" | "bicycle_parking" | "post_box" | "recycling" | "vending_machine" | "parking_entrance" | "waste_disposal" | "bbq" | "clock" | "grave_yard_x"
        ),
        3 => !matches!(v, "pitch_x"),
        4 | 5 => v == "station" || v == "halt",
        6 => !matches!(v, "runway" | "taxiway" | "taxilane" | "apron" | "gate" | "holding_position" | "parking_position"),
        8 => !matches!(v, "tree" | "tree_row" | "wood" | "scrub" | "grassland" | "heath" | "bare_rock" | "scree" | "cliff" | "coastline" | "valley" | "sand" | "wetland" | "fell" | "shingle" | "mud"),
        11 => v == "defibrillator",
        _ => !v.is_empty() && v != "no" && v != "yes_x",
    }
}

fn place_kind(v: &str) -> Option<&'static str> {
    Some(match v {
        "city" => "city",
        "town" => "town",
        "village" => "village",
        "hamlet" => "hamlet",
        "suburb" => "suburb",
        "neighbourhood" => "neighbourhood",
        "quarter" => "quarter",
        // named squares ("כיכר רבין") are places to search for, ranked by their town
        "square" => "landmark",
        _ => return None,
    })
}

fn street_highway(v: &str) -> bool {
    matches!(
        v,
        "motorway" | "trunk" | "primary" | "secondary" | "tertiary" | "unclassified" | "residential" | "living_street" | "pedestrian" | "road"
    )
}

fn classify<'a>(tags: impl Iterator<Item = (&'a str, &'a str)>) -> Option<Roles> {
    let (mut name, mut name_he, mut name_en, mut name_ar) = ("", "", "", "");
    let (mut place, mut highway, mut hn, mut street, mut addr_place, mut city) = ("", "", "", "", "", "");
    let mut religion = "";
    let mut denomination = "";
    let mut enforcement = "";
    let mut road_ref = "";
    let mut hours = "";
    let mut kosher = false;
    let mut pop = 0i64;
    let mut pc: [&str; 12] = [""; 12];
    let (mut phone, mut website, mut brand, mut brand_he, mut operator, mut wikipedia, mut wikidata) = ("", "", "", "", "", "", "");
    let (mut capacity, mut shelter_type, mut area) = ("", "", "");
    let mut sockets: Vec<&str> = Vec::new();
    let mut alt: Vec<&str> = Vec::new();
    for (k, v) in tags {
        match k {
            "name" => name = v,
            "name:he" => name_he = v,
            "name:en" => name_en = v,
            "name:ar" => name_ar = v,
            "place" => place = v,
            "highway" => highway = v,
            "ref" => road_ref = v,
            "addr:housenumber" => hn = v,
            "addr:street" => street = v,
            "addr:place" => addr_place = v,
            "addr:city" => city = v,
            "religion" => religion = v,
            "denomination" => denomination = v,
            "enforcement" => enforcement = v,
            "opening_hours" => hours = v,
            "diet:kosher" | "kosher" => kosher = matches!(v, "yes" | "only"),
            "population" => pop = v.trim().replace(',', "").parse().unwrap_or(0),
            "phone" | "contact:phone" | "contact:mobile" if phone.is_empty() => phone = v,
            "website" | "contact:website" | "url" if website.is_empty() => website = v,
            "brand" => brand = v,
            "brand:he" => brand_he = v,
            "operator" | "operator:he" if operator.is_empty() || k == "operator:he" => operator = v,
            "wikipedia" => wikipedia = v,
            "wikidata" => wikidata = v,
            "official_name" | "official_name:he" | "alt_name" | "alt_name:he" | "old_name" | "old_name:he" | "short_name" | "short_name:he" | "official_name:en" | "alt_name:en" => alt.push(v),
            "capacity" => capacity = v,
            "shelter_type" => shelter_type = v,
            "area" => area = v,
            _ => {
                if let Some(s) = k.strip_prefix("socket:") {
                    if !s.contains(':') && v != "no" && v != "0" {
                        sockets.push(s);
                    }
                } else if let Some(i) = POI_KEYS.iter().position(|x| *x == k) {
                    pc[i] = v;
                }
            }
        }
    }
    let primary = if !name_he.is_empty() { name_he } else { name };
    let road_refs = if road_highway(highway) { numeric_refs(road_ref) } else { Vec::new() };
    // point of interest: named, or of a kind that is useful without a name
    let mut poi = None;
    let mut poi_val = String::new();
    // a church or a mosque under any tag (sight, ruin, hostel …), in any of its names
    let hidden_name = [name, name_he, name_en, name_ar].iter().any(|n| super::categories::named_hidden(n));
    for i in 0..POI_KEYS.len() {
        if pc[i].is_empty() || !poi_ok(i, pc[i]) {
            continue;
        }
        let mut val = pc[i].to_string();
        if val == "place_of_worship" && matches!(religion, "jewish" | "muslim" | "christian") {
            val = format!("place_of_worship:{religion}");
        }
        // only Orthodox synagogues are listed: no other stream, no other religion
        if val.starts_with("place_of_worship") && (super::categories::other_denomination(denomination) || !(religion.is_empty() || religion == "jewish")) {
            continue;
        }
        if hidden_name {
            continue;
        }
        // churches and mosques are left out; untagged synagogues get their religion
        match super::categories::normalize(&val, primary) {
            Some(c) if super::categories::is_hidden(c) => continue,
            Some(c) => val = c.to_string(),
            None => {}
        }
        if val == "shelter" && SHELTER_SKIP.contains(&shelter_type) {
            continue;
        }
        if primary.is_empty() && !NAMELESS_OK.contains(&val.as_str()) {
            continue;
        }
        poi = Some(POI_KEYS[i]);
        poi_val = val;
        break;
    }
    // enforcement cameras: highway=speed_camera, or a node tagged enforcement=traffic_signals /
    // red_light_camera / maxspeed (red-light cameras are often drawn on the signal node)
    if poi.is_none() && (highway == "speed_camera" || matches!(enforcement, "traffic_signals" | "red_light_camera" | "maxspeed" | "average_speed")) {
        poi = Some("highway");
        poi_val = if matches!(enforcement, "traffic_signals" | "red_light_camera") { "red_light_camera" } else { "speed_camera" }.to_string();
    }
    if primary.is_empty() && hn.is_empty() && road_refs.is_empty() && poi.is_none() {
        return None;
    }
    let mut names = Names { he: primary.to_string(), en: name_en.to_string(), ar: name_ar.to_string() };
    if !name.is_empty() && name != primary {
        if names.en.is_empty() && has_latin(name) {
            names.en = name.to_string();
        } else if names.ar.is_empty() && has_arabic(name) {
            names.ar = name.to_string();
        }
    }
    let mut place = if primary.is_empty() { None } else { place_kind(place).map(|k| (k, pop)) };
    // named tourist attractions are also searchable as places (they stay map POIs too)
    if place.is_none() && !primary.is_empty() && pc[2] == "attraction" && !hidden_name {
        place = Some(("landmark", 0));
    }
    // a named pedestrian area is a square ("כיכר רבין" is mapped this way, not as place=square)
    if place.is_none() && !primary.is_empty() && highway == "pedestrian" && area == "yes" {
        place = Some(("landmark", 0));
    }
    let street_role = !primary.is_empty() && street_highway(highway);
    let st = if !street.is_empty() { street } else { addr_place };
    let addr = if !hn.is_empty() && !st.is_empty() { Some((hn.to_string(), st.to_string())) } else { None };
    if place.is_none() && !street_role && addr.is_none() && poi.is_none() && road_refs.is_empty() {
        return None;
    }
    let mut info = PoiInfo::default();
    let mut alt_names: Vec<String> = alt.iter().filter(|a| **a != primary).map(|a| a.to_string()).collect();
    if poi.is_some() || place.is_some() {
        info.wikipedia = first_value(wikipedia, 200).filter(|w| w.contains(':'));
        info.wikidata = first_value(wikidata, 24).filter(|q| q.starts_with('Q'));
    }
    if poi.is_some() {
        info.phone = first_value(phone, 40);
        info.website = first_value(website, 200).filter(|w| w.contains('.'));
        info.brand = first_value(if brand_he.is_empty() { brand } else { brand_he }, 80);
        info.operator = first_value(operator, 80);
        if poi_val == "charging_station" {
            info.extra = charging_line(capacity, &sockets);
        }
        if let Some((h, s)) = &addr {
            // the city is added at insert time when not tagged
            info.address = Some(if city.is_empty() { format!("{s} {h}") } else { format!("{s} {h}, {city}") });
        }
        for v in [&info.brand, &info.operator].into_iter().flatten() {
            if v != primary {
                alt_names.push(v.clone());
            }
        }
        if !brand.is_empty() && brand != brand_he && brand != primary {
            alt_names.push(brand.to_string());
        }
        if let Some(k) = info.phone.as_deref().and_then(phone_key) {
            alt_names.push(k);
        }
    }
    Some(Roles {
        names,
        place,
        street: street_role,
        addr,
        addr_city: if city.is_empty() { None } else { Some(city.to_string()) },
        hours: if poi.is_some() { hours.trim().to_string() } else { String::new() },
        kosher: poi.is_some() && kosher,
        poi,
        poi_val,
        road_refs,
        info,
        alt: alt_names.join(" "),
    })
}

// ------------------------------------------------------------------ pass 1 state

#[derive(Default)]
struct Interner {
    map: FxHashMap<String, u32>,
    vec: Vec<String>,
}
impl Interner {
    fn id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.map.get(s) {
            return i;
        }
        let i = self.vec.len() as u32;
        self.vec.push(s.to_string());
        self.map.insert(s.to_string(), i);
        i
    }
}

type Pos = Option<(f64, f64)>;
type Span = (u32, u32);

struct PlaceRaw {
    names: Names,
    kind: &'static str,
    pop: i64,
    pos: Pos,
    refs: Span,
    info: PoiInfo,
    alt: String,
}
struct StreetRaw {
    names: Names,
    refs: Span,
    /// `addr:city` on the way (OsmAnd imports carry it: their address data knows each street's
    /// town exactly, which beats the nearest town centre)
    city: Option<u32>,
}
struct AddrRaw {
    street: u32,
    hn: Box<str>,
    city: Option<u32>,
    pos: Pos,
    refs: Span,
    /// 0 = an address point / building, 1 = placed along an `addr:interpolation` way
    src: u8,
}
struct PoiRaw {
    names: Names,
    cat: u32,
    hours: Option<Box<str>>,
    kosher: bool,
    pos: Pos,
    refs: Span,
    info: PoiInfo,
    alt: String,
}
/// A regional council ("מועצה אזורית עמק חפר"): an `admin_level=8` boundary relation. In Israel
/// these exist only as boundaries – no `place` node – so without them a council's name fell to
/// any street of the same name ("עמק חפר" → a street in Netanya).
struct CouncilRaw {
    /// short names ("עמק חפר" / "Emek Hefer")
    names: Names,
    /// the full names, indexed as alternative names
    full: String,
    /// member ways (outer and inner: rings are told apart by even-odd containment)
    ways: Vec<i64>,
    info: PoiInfo,
}

/// A municipality (city / local council): an `admin_level=8` boundary relation that is not a
/// regional council. Points inside it belong to its town even when another town's centre is
/// nearer ("פסגת זאב" is in ירושלים although א-ראם / ענאתא are closer than Jerusalem's centre).
struct MuniRaw {
    /// canonical names (`canon`) of the relation, matched against the settlement names
    names: Vec<String>,
    ways: Vec<i64>,
}

/// Canonical names of a municipality boundary relation, or None for any other relation
/// (regional councils included: they hold many settlements).
fn muni_names<'a>(tags: impl Iterator<Item = (&'a str, &'a str)>) -> Option<Vec<String>> {
    let (mut boundary, mut level) = ("", "");
    let mut names: Vec<&str> = Vec::new();
    for (k, v) in tags {
        match k {
            "boundary" => boundary = v,
            "admin_level" => level = v,
            "name" | "name:he" | "name:en" | "name:ar" | "official_name" | "alt_name" => names.extend(v.split(['|', ';'])),
            _ => {}
        }
    }
    if boundary != "administrative" || level != "8" || names.iter().any(|n| n.trim_start().starts_with(COUNCIL_HE)) {
        return None;
    }
    let mut out: Vec<String> = names.into_iter().map(|n| canon(n.trim())).filter(|n| !n.is_empty()).collect();
    out.sort();
    out.dedup();
    (!out.is_empty()).then_some(out)
}

const COUNCIL_HE: &str = "מועצה אזורית";

/// Short names of a regional-council boundary relation, or None for any other relation.
fn council_names<'a>(tags: impl Iterator<Item = (&'a str, &'a str)>) -> Option<(Names, String, PoiInfo)> {
    let (mut boundary, mut level, mut name, mut he, mut en, mut ar, mut wikipedia, mut wikidata) = ("", "", "", "", "", "", "", "");
    for (k, v) in tags {
        match k {
            "boundary" => boundary = v,
            "admin_level" => level = v,
            "name" => name = v,
            "name:he" => he = v,
            "name:en" => en = v,
            "name:ar" => ar = v,
            "wikipedia" => wikipedia = v,
            "wikidata" => wikidata = v,
            _ => {}
        }
    }
    if boundary != "administrative" || level != "8" {
        return None;
    }
    let he_full = [he, name].into_iter().find(|n| n.trim_start().starts_with(COUNCIL_HE))?.trim();
    let short_he = he_full[COUNCIL_HE.len()..].trim().trim_start_matches(['-', '–']).trim();
    if short_he.is_empty() {
        return None;
    }
    let short_en = en.trim().strip_suffix("Regional Council").map(str::trim).unwrap_or("");
    let mut full = vec![he_full];
    if !en.is_empty() {
        full.push(en.trim());
    }
    let info = PoiInfo {
        wikipedia: first_value(wikipedia, 200).filter(|w| w.contains(':')),
        wikidata: first_value(wikidata, 24).filter(|q| q.starts_with('Q')),
        ..Default::default()
    };
    Some((Names { he: short_he.to_string(), en: short_en.to_string(), ar: ar.trim().to_string() }, full.join(" "), info))
}

/// Even-odd point-in-polygon over all rings (1e-7° coordinates).
fn in_rings(rings: &[Vec<[i32; 2]>], p: (f64, f64)) -> bool {
    let (x, y) = (p.0 * E7, p.1 * E7);
    let mut inside = false;
    for r in rings {
        for w in r.windows(2) {
            let (ax, ay, bx, by) = (w[0][0] as f64, w[0][1] as f64, w[1][0] as f64, w[1][1] as f64);
            if (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax) {
                inside = !inside;
            }
        }
    }
    inside
}

/// Area-weighted centroid of the rings (holes count negative with even-odd orientation ignored:
/// the outer rings dominate, which is all a label point needs).
fn rings_centroid(rings: &[Vec<[i32; 2]>]) -> Option<(f64, f64)> {
    let (mut a, mut cx, mut cy) = (0f64, 0f64, 0f64);
    for r in rings {
        let (ox, oy) = (r[0][0] as f64, r[0][1] as f64);
        let (mut ra, mut rx, mut ry) = (0f64, 0f64, 0f64);
        for w in r.windows(2) {
            let (x0, y0, x1, y1) = (w[0][0] as f64 - ox, w[0][1] as f64 - oy, w[1][0] as f64 - ox, w[1][1] as f64 - oy);
            let c = x0 * y1 - x1 * y0;
            ra += c;
            rx += (x0 + x1) * c;
            ry += (y0 + y1) * c;
        }
        if ra.abs() < 1.0 {
            continue;
        }
        // orient every ring positive: separate outer rings add up instead of cancelling
        let s = ra.signum();
        a += ra * s;
        cx += (rx / (3.0 * ra) + ox) * ra * s;
        cy += (ry / (3.0 * ra) + oy) * ra * s;
    }
    (a > 0.0).then(|| (cx / a / E7, cy / a / E7))
}

/// A point inside the rings near `c`: the middle of the widest inside stretch of the horizontal
/// line through `c` (a concave council's centroid can fall outside it).
fn interior_point(rings: &[Vec<[i32; 2]>], c: (f64, f64)) -> Option<(f64, f64)> {
    let y = c.1 * E7;
    let mut xs: Vec<f64> = Vec::new();
    for r in rings {
        for w in r.windows(2) {
            let (ax, ay, bx, by) = (w[0][0] as f64, w[0][1] as f64, w[1][0] as f64, w[1][1] as f64);
            if (ay > y) != (by > y) {
                xs.push(ax + (y - ay) / (by - ay) * (bx - ax));
            }
        }
    }
    xs.sort_by(f64::total_cmp);
    xs.as_chunks::<2>()
        .0
        .iter()
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .map(|p| ((p[0] + p[1]) / 2.0 / E7, c.1))
}

/// An OSM `addr:interpolation` way: numbers between its address nodes, `step` 2 (even / odd) or 1.
struct InterpRaw {
    step: u8,
    refs: Span,
}

#[derive(Default)]
struct State {
    arena: Vec<i64>,
    places: Vec<PlaceRaw>,
    streets: Vec<StreetRaw>,
    addrs: Vec<AddrRaw>,
    pois: Vec<PoiRaw>,
    strs: Interner,
    nodes_seen: u64,
    /// node id -> index in `addrs` (address nodes; the ends of interpolation ways)
    addr_nodes: FxHashMap<i64, u32>,
    interps: Vec<InterpRaw>,
    councils: Vec<CouncilRaw>,
    munis: Vec<MuniRaw>,
}

impl State {
    fn add_interp(&mut self, step: u8, refs: &[i64]) {
        if refs.len() < 2 {
            return;
        }
        let s = self.arena.len() as u32;
        self.arena.extend_from_slice(refs);
        self.interps.push(InterpRaw { step, refs: (s, refs.len() as u32) });
    }

    fn add(&mut self, r: Roles, pos: Pos, refs: &[i64], node_id: Option<i64>) {
        let span = if refs.is_empty() {
            (0, 0)
        } else {
            let s = self.arena.len() as u32;
            self.arena.extend_from_slice(refs);
            (s, refs.len() as u32)
        };
        if let Some((kind, pop)) = r.place {
            self.places.push(PlaceRaw { names: r.names.clone(), kind, pop, pos, refs: span, info: r.info.clone(), alt: r.alt.clone() });
        }
        if r.street && pos.is_none() {
            let city = r.addr_city.as_deref().map(|c| self.strs.id(c));
            self.streets.push(StreetRaw { names: r.names.clone(), refs: span, city });
        }
        if pos.is_none() {
            for n in &r.road_refs {
                let names = Names { he: format!("כביש {n}"), en: format!("Route {n}"), ar: String::new() };
                self.streets.push(StreetRaw { names, refs: span, city: None });
            }
        }
        if let Some((hn, st)) = r.addr {
            let street = self.strs.id(&st);
            let city = r.addr_city.as_deref().map(|c| self.strs.id(c));
            if let Some(id) = node_id {
                self.addr_nodes.insert(id, self.addrs.len() as u32);
            }
            self.addrs.push(AddrRaw { street, hn: hn.into_boxed_str(), city, pos, refs: span, src: 0 });
        }
        if r.poi.is_some() {
            let cat = self.strs.id(&r.poi_val);
            let hours = (!r.hours.is_empty()).then(|| r.hours.into_boxed_str());
            self.pois.push(PoiRaw { names: r.names, cat, hours, kosher: r.kosher, pos, refs: span, info: r.info, alt: r.alt });
        }
    }

    fn node<'a>(&mut self, id: i64, tags: impl Iterator<Item = (&'a str, &'a str)>, lon: f64, lat: f64) {
        self.nodes_seen += 1;
        if let Some(r) = classify(tags) {
            self.add(r, Some((lon, lat)), &[], Some(id));
        }
    }
}

// ------------------------------------------------------------------ geometry helpers

const E7: f64 = 1e7;

fn centroid(pts: &[(i32, i32)]) -> Option<(f64, f64)> {
    if pts.is_empty() {
        return None;
    }
    let (mut sx, mut sy) = (0f64, 0f64);
    for p in pts {
        sx += p.0 as f64;
        sy += p.1 as f64;
    }
    let n = pts.len() as f64;
    Some((sx / n / E7, sy / n / E7))
}

fn seg_len_m(a: (i32, i32), b: (i32, i32)) -> f64 {
    let dx = (b.0 - a.0) as f64 / E7 * COS_LAT() * 111_320.0;
    let dy = (b.1 - a.1) as f64 / E7 * 110_574.0;
    (dx * dx + dy * dy).sqrt()
}

fn simplify(pts: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let len: f64 = pts.windows(2).map(|w| seg_len_m(w[0], w[1])).sum();
    let n = ((len / 80.0).ceil() as usize + 1).clamp(2, 40).min(pts.len());
    if n >= pts.len() {
        return pts.to_vec();
    }
    (0..n).map(|i| pts[i * (pts.len() - 1) / (n - 1)]).collect()
}

/// Blob: repeated [u16 count][count * (i32 lon_e7, i32 lat_e7)] little endian.
pub(crate) fn encode_geom(ways: &[Vec<(i32, i32)>]) -> Vec<u8> {
    let mut b = Vec::new();
    for w in ways {
        b.extend_from_slice(&(w.len() as u16).to_le_bytes());
        for p in w {
            b.extend_from_slice(&p.0.to_le_bytes());
            b.extend_from_slice(&p.1.to_le_bytes());
        }
    }
    b
}

pub(crate) fn decode_geom(b: &[u8]) -> Vec<Vec<[f64; 2]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 <= b.len() {
        let n = u16::from_le_bytes([b[i], b[i + 1]]) as usize;
        i += 2;
        let mut w = Vec::with_capacity(n);
        for _ in 0..n {
            if i + 8 > b.len() {
                break;
            }
            let lon = i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            let lat = i32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]);
            w.push([lon as f64 / E7, lat as f64 / E7]);
            i += 8;
        }
        out.push(w);
    }
    out
}

// ------------------------------------------------------------------ city index

struct CityPt {
    xy: [f64; 2],
    idx: u32,
}
impl RTreeObject for CityPt {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_point(self.xy)
    }
}
impl PointDistance for CityPt {
    fn distance_2(&self, p: &[f64; 2]) -> f64 {
        let dx = self.xy[0] - p[0];
        let dy = self.xy[1] - p[1];
        dx * dx + dy * dy
    }
}

struct CityIndex {
    tree: RTree<CityPt>,
    names: Vec<String>,
    pops: Vec<i64>,
    /// place node (lon, lat) and OSM place kind of each town
    pos: Vec<(f64, f64)>,
    kinds: Vec<&'static str>,
    /// municipal boundaries by bounding box (lon/lat); data = index in `munis`
    muni_tree: RTree<GeomWithData<Rectangle<[f64; 2]>, usize>>,
    /// (rings, town index, bbox area) of each municipality whose town is in the index
    munis: Vec<(Vec<Vec<[i32; 2]>>, usize, f64)>,
}

impl CityIndex {
    /// The town a point belongs to: the municipality whose boundary holds it (smallest first),
    /// unless the nearest town centre lies inside that same boundary and the municipality is not
    /// a city (a local council of several villages keeps each village's own name); else the
    /// nearest town centre.
    fn at(&self, lon: f64, lat: f64) -> Option<usize> {
        let near = self.nearest(lon, lat);
        let muni = self
            .muni_tree
            .locate_all_at_point(&[lon, lat])
            .map(|g| &self.munis[g.data])
            .filter(|m| in_rings(&m.0, (lon, lat)))
            .min_by(|a, b| a.2.total_cmp(&b.2));
        let Some((rings, town, _)) = muni else { return near };
        match near {
            Some(n) if n == *town => near,
            Some(n) if self.kinds[*town] != "city" && in_rings(rings, self.pos[n]) => near,
            _ => Some(*town),
        }
    }

    /// Attach the municipal boundaries whose name is a town of the index and which hold that
    /// town's place node.
    fn set_munis(&mut self, munis: Vec<(Vec<String>, Vec<Vec<[i32; 2]>>)>) {
        let mut by_name: FxHashMap<String, Vec<usize>> = FxHashMap::default();
        for (i, n) in self.names.iter().enumerate() {
            by_name.entry(canon(n)).or_default().push(i);
        }
        let mut rects = Vec::new();
        for (names, rings) in munis {
            let Some(town) = names.iter().filter_map(|n| by_name.get(n)).flatten().copied().find(|&i| in_rings(&rings, self.pos[i])) else {
                continue;
            };
            let pts = rings.iter().flatten();
            let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
            for p in pts {
                let (x, y) = (p[0] as f64 / E7, p[1] as f64 / E7);
                lo = [lo[0].min(x), lo[1].min(y)];
                hi = [hi[0].max(x), hi[1].max(y)];
            }
            let area = (hi[0] - lo[0]) * (hi[1] - lo[1]);
            rects.push(GeomWithData::new(Rectangle::from_corners(lo, hi), self.munis.len()));
            self.munis.push((rings, town, area));
        }
        self.muni_tree = RTree::bulk_load(rects);
    }

    fn nearest(&self, lon: f64, lat: f64) -> Option<usize> {
        let q = [lon * COS_LAT(), lat];
        let mut best: Option<(f64, usize)> = None;
        for c in self.tree.nearest_neighbor_iter(&q).take(6) {
            let d = c.distance_2(&q).sqrt() * 111_320.0;
            let pop = self.pops[c.idx as usize] as f64;
            let radius = (200.0 * (pop / 1000.0).sqrt()).max(600.0);
            let eff = d / radius;
            if d > 30_000.0 {
                continue;
            }
            if best.is_none_or(|(b, _)| eff < b) {
                best = Some((eff, c.idx as usize));
            }
        }
        best.map(|b| b.1)
    }
}

fn default_pop(kind: &str) -> i64 {
    match kind {
        "city" => 50_000,
        "town" => 12_000,
        "village" => 1_500,
        "hamlet" => 300,
        "suburb" => 15_000,
        _ => 5_000,
    }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "city" => 0,
        "town" => 1,
        "village" => 2,
        "suburb" => 3,
        "hamlet" => 4,
        "neighbourhood" => 5,
        _ => 6,
    }
}

fn hash_key<T: Hash>(t: &T) -> u64 {
    let mut h = FxHasher::default();
    t.hash(&mut h);
    h.finish()
}

/// Town / street key for matching data.gov.il names with OSM names: canonical, spelling-folded.
fn syn_key(s: &str) -> String {
    canon(s).split(' ').filter(|t| !t.is_empty()).map(spell_fold).collect::<Vec<_>>().join(" ")
}

/// Are two names (canonical tokens) one business? Equal, or one inside the other when the
/// shorter says enough ("ארומה" in "ארומה תל אביב", not "סופר" in "סופר פארם").
fn same_name(a: &[String], b: &[String]) -> bool {
    let (s, l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if s.is_empty() || !s.iter().all(|t| l.contains(t)) {
        return false;
    }
    s.len() == l.len() || s.len() >= 2 || s[0].chars().count() >= 5
}

fn name_of(n: &Names) -> String {
    n.primary().to_string()
}

// ------------------------------------------------------------------ interpolation ways

/// Addresses along OSM `addr:interpolation` ways: between two consecutive address nodes of the
/// way (same street, numbers of the way's parity), every missing number is placed at its share
/// of the way's length. Numbers that exist as real address points are skipped.
fn interpolate(st: &State, needed: &[i64], coords: &[(i32, i32)]) -> Vec<AddrRaw> {
    let coord = |id: i64| -> Option<(i32, i32)> { needed.binary_search(&id).ok().map(|i| coords[i]).filter(|c| c.0 != i32::MIN) };
    let real: FxHashSet<(u32, String)> = st.addrs.iter().map(|a| (a.street, housenumber_key(&a.hn).0)).collect();
    let mut out = Vec::new();
    for ip in &st.interps {
        let ids = &st.arena[ip.refs.0 as usize..(ip.refs.0 + ip.refs.1) as usize];
        let anchors: Vec<(usize, u32)> = ids.iter().enumerate().filter_map(|(k, id)| st.addr_nodes.get(id).map(|&a| (k, a))).collect();
        for w in anchors.windows(2) {
            let ((k1, a1), (k2, a2)) = (w[0], w[1]);
            let (r1, r2) = (&st.addrs[a1 as usize], &st.addrs[a2 as usize]);
            if r1.street != r2.street {
                continue;
            }
            let (Some(n1), Some(n2)) = (housenumber_key(&r1.hn).1, housenumber_key(&r2.hn).1) else { continue };
            let step = i64::from(ip.step);
            let span = (n2 - n1).abs();
            if span <= step || span > 600 || span % step != 0 {
                continue;
            }
            let pts: Vec<(i32, i32)> = ids[k1..=k2].iter().filter_map(|&id| coord(id)).collect();
            if pts.len() < 2 {
                continue;
            }
            let mut cum = vec![0.0f64];
            for s in pts.windows(2) {
                cum.push(cum.last().unwrap() + seg_len_m(s[0], s[1]));
            }
            let total = *cum.last().unwrap();
            if total <= 0.5 || total > 5000.0 {
                continue;
            }
            let dir = if n2 > n1 { step } else { -step };
            let mut n = n1 + dir;
            while n != n2 {
                let target = (n - n1) as f64 / (n2 - n1) as f64 * total;
                let j = cum.partition_point(|&c| c < target).clamp(1, pts.len() - 1);
                let f = ((target - cum[j - 1]) / (cum[j] - cum[j - 1]).max(1e-9)).clamp(0.0, 1.0);
                let (a, b) = (pts[j - 1], pts[j]);
                let lon = (a.0 as f64 + (b.0 - a.0) as f64 * f) / E7;
                let lat = (a.1 as f64 + (b.1 - a.1) as f64 * f) / E7;
                let hn = n.to_string();
                if !real.contains(&(r1.street, housenumber_key(&hn).0)) {
                    out.push(AddrRaw { street: r1.street, hn: hn.into_boxed_str(), city: r1.city, pos: Some((lon, lat)), refs: (0, 0), src: 1 });
                }
                n += dir;
            }
        }
    }
    log::info!("geocode: {} interpolation ways → {} addresses", st.interps.len(), out.len());
    out
}

// ------------------------------------------------------------------ build

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE places(id INTEGER PRIMARY KEY, name_he TEXT, name_en TEXT, name_ar TEXT, kind TEXT,
    lon REAL, lat REAL, population INTEGER, city TEXT, info TEXT);
CREATE TABLE streets(id INTEGER PRIMARY KEY, name TEXT, city TEXT, ckey TEXT, city_key TEXT,
    lon REAL, lat REAL, minlon REAL, minlat REAL, maxlon REAL, maxlat REAL, geom BLOB);
CREATE TABLE addresses(id INTEGER PRIMARY KEY, street TEXT, housenumber TEXT, housenumber_num INTEGER,
    city TEXT, lon REAL, lat REAL, street_key TEXT, hn_key TEXT, src INTEGER NOT NULL DEFAULT 0);
CREATE TABLE pois(id INTEGER PRIMARY KEY, name TEXT, category TEXT, lon REAL, lat REAL, city TEXT,
    hours TEXT, flags INTEGER NOT NULL DEFAULT 0, minzoom INTEGER NOT NULL DEFAULT 0, info TEXT);
CREATE TABLE wiki(tag TEXT PRIMARY KEY, title TEXT, extract TEXT, url TEXT, lang TEXT);
CREATE TABLE wiki_qid(qid TEXT PRIMARY KEY, tag TEXT);
CREATE TABLE street_syn(city_key TEXT, alias TEXT, ckey TEXT);
CREATE VIRTUAL TABLE places_fts USING fts5(search, content='', tokenize='unicode61 remove_diacritics 2', detail=none, prefix='2 3');
CREATE VIRTUAL TABLE streets_fts USING fts5(search, content='', tokenize='unicode61 remove_diacritics 2', detail=none, prefix='2 3');
CREATE VIRTUAL TABLE pois_fts USING fts5(search, content='', tokenize='unicode61 remove_diacritics 2', detail=none, prefix='2 3');
CREATE VIRTUAL TABLE streets_tri USING fts5(k, content='', tokenize='trigram', detail=none);
CREATE VIRTUAL TABLE streets_rt USING rtree(id, minlon, maxlon, minlat, maxlat);
CREATE VIRTUAL TABLE pois_rt USING rtree(id, minlon, maxlon, minlat, maxlat);
";

fn resolve(span: Span, arena: &[i64], needed: &[i64], coords: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let (s, n) = (span.0 as usize, span.1 as usize);
    let mut out = Vec::with_capacity(n);
    for id in &arena[s..s + n] {
        if let Ok(i) = needed.binary_search(id) {
            let c = coords[i];
            if c.0 != i32::MIN {
                out.push(c);
            }
        }
    }
    out
}

/// Build for a region centred around latitude `ref_lat` (degrees); `extra` points of interest
/// (open-data sources) join the OSM ones unless OSM has the same category within ~100 m.
pub fn build_at(
    pbf: &Path,
    out: &Path,
    ref_lat: f64,
    extra: &[super::datagov::ExtPoi],
    biz: &super::overture::Loaded,
    syn: &[super::datagov::SynGroup],
    fetch_wiki: bool,
    progress: ProgressFn,
) -> Result<()> {
    COS_LAT_TL.with(|c| c.set(ref_lat.to_radians().cos().max(0.2)));
    let t0 = Instant::now();
    let p = |done: u64, msg: &str| progress(ProgressPhase::Processing, done, 100, msg);
    if !p(0, "קריאת נתוני OSM (שלב 1)") {
        bail!("cancelled");
    }

    // ---- pass 1: tagged objects
    let mut st = State::default();
    {
        let reader = ElementReader::from_path(pbf).with_context(|| format!("open {}", pbf.display()))?;
        reader.for_each(|el| match el {
            Element::Node(n) => st.node(n.id(), n.tags(), n.lon(), n.lat()),
            Element::DenseNode(n) => st.node(n.id(), n.tags(), n.lon(), n.lat()),
            Element::Way(w) => {
                let step = w.tags().find(|(k, _)| *k == "addr:interpolation").map(|(_, v)| match v {
                    "even" | "odd" => 2u8,
                    "all" | "1" => 1,
                    _ => 0,
                });
                if let Some(step) = step.filter(|s| *s > 0) {
                    let refs: Vec<i64> = w.refs().collect();
                    st.add_interp(step, &refs);
                }
                if let Some(r) = classify(w.tags()) {
                    let refs: Vec<i64> = w.refs().collect();
                    st.add(r, None, &refs, None);
                }
            }
            Element::Relation(r) => {
                if let Some((names, full, info)) = council_names(r.tags()) {
                    let ways = r.members().filter(|m| m.member_type == osmpbf::RelMemberType::Way).map(|m| m.member_id).collect();
                    st.councils.push(CouncilRaw { names, full, ways, info });
                } else if let Some(names) = muni_names(r.tags()) {
                    let ways = r.members().filter(|m| m.member_type == osmpbf::RelMemberType::Way).map(|m| m.member_id).collect();
                    st.munis.push(MuniRaw { names, ways });
                }
            }
        })?;
    }
    // ---- pass 1b: node lists of the council boundaries' ways (relations come after the ways,
    // so their members are only known now)
    let mut council_ways: FxHashMap<i64, Span> = FxHashMap::default();
    if !st.councils.is_empty() || !st.munis.is_empty() {
        let wanted: FxHashSet<i64> =
            st.councils.iter().flat_map(|c| c.ways.iter().copied()).chain(st.munis.iter().flat_map(|m| m.ways.iter().copied())).collect();
        let mut found: Vec<(i64, Vec<i64>)> = Vec::new();
        for blob in BlobReader::from_path(pbf)? {
            let blob = blob?;
            if let BlobDecode::OsmData(block) = blob.decode()? {
                for g in block.groups() {
                    for w in g.ways() {
                        if wanted.contains(&w.id()) {
                            found.push((w.id(), w.refs().collect()));
                        }
                    }
                }
            }
        }
        for (id, refs) in found {
            let s = st.arena.len() as u32;
            st.arena.extend_from_slice(&refs);
            council_ways.insert(id, (s, refs.len() as u32));
        }
        log::info!(
            "geocode pass1b {:?}: {} councils, {} municipalities, {} boundary ways",
            t0.elapsed(),
            st.councils.len(),
            st.munis.len(),
            council_ways.len()
        );
    }
    log::info!(
        "geocode pass1 {:?}: places {} streets {} addrs {} pois {}",
        t0.elapsed(),
        st.places.len(),
        st.streets.len(),
        st.addrs.len(),
        st.pois.len()
    );
    if !p(30, "פענוח קואורדינטות (שלב 2)") {
        bail!("cancelled");
    }

    // ---- pass 2: node coordinates for the ways
    let mut needed = st.arena.clone();
    needed.sort_unstable();
    needed.dedup();
    let mut coords = vec![(i32::MIN, 0i32); needed.len()];
    if !needed.is_empty() {
        let (lo, hi) = (needed[0], *needed.last().unwrap());
        let mut put = |id: i64, lon: i32, lat: i32| {
            if id >= lo && id <= hi {
                if let Ok(i) = needed.binary_search(&id) {
                    coords[i] = (lon, lat);
                }
            }
        };
        for blob in BlobReader::from_path(pbf)? {
            let blob = blob?;
            if let BlobDecode::OsmData(block) = blob.decode()? {
                let mut saw_way = false;
                for el in block.elements() {
                    match el {
                        Element::Node(n) => put(n.id(), n.decimicro_lon(), n.decimicro_lat()),
                        Element::DenseNode(n) => put(n.id(), n.decimicro_lon(), n.decimicro_lat()),
                        Element::Way(_) | Element::Relation(_) => {
                            saw_way = true;
                            break;
                        }
                    }
                }
                if saw_way {
                    break;
                }
            }
        }
    }
    log::info!("geocode pass2 {:?}", t0.elapsed());
    if !p(50, "בניית אינדקס יישובים ומקומות") {
        bail!("cancelled");
    }

    // ---- places
    struct PlaceFinal {
        names: Names,
        kind: &'static str,
        pop: i64,
        lon: f64,
        lat: f64,
        info: PoiInfo,
        alt: String,
    }
    let mut pfs: Vec<PlaceFinal> = Vec::new();
    for pr in &st.places {
        let pos = match pr.pos {
            Some(p) => Some(p),
            None => centroid(&resolve(pr.refs, &st.arena, &needed, &coords)),
        };
        if let Some((lon, lat)) = pos {
            let pop = if pr.pop > 0 { pr.pop } else { default_pop(pr.kind) };
            pfs.push(PlaceFinal { names: pr.names.clone(), kind: pr.kind, pop, lon, lat, info: pr.info.clone(), alt: pr.alt.clone() });
        }
    }
    pfs.sort_by(|a, b| kind_rank(a.kind).cmp(&kind_rank(b.kind)).then(b.pop.cmp(&a.pop)));
    // dedupe same-named settlements closer than 3 km
    {
        let mut seen: FxHashMap<(String, &str), Vec<(f64, f64)>> = FxHashMap::default();
        pfs.retain(|p| {
            if matches!(p.kind, "city" | "town" | "village" | "hamlet") {
                let e = seen.entry((canon(p.names.primary()), p.kind)).or_default();
                if e.iter().any(|q| ((q.0 - p.lon) * COS_LAT()).hypot(q.1 - p.lat) * 111_320.0 < 3000.0) {
                    return false;
                }
                e.push((p.lon, p.lat));
            }
            true
        });
    }
    let mut cities = CityIndex {
        tree: RTree::new(),
        names: vec![],
        pops: vec![],
        pos: vec![],
        kinds: vec![],
        muni_tree: RTree::new(),
        munis: vec![],
    };
    {
        let mut pts = Vec::new();
        for p in &pfs {
            if matches!(p.kind, "city" | "town" | "village" | "hamlet") {
                let idx = cities.names.len() as u32;
                cities.names.push(name_of(&p.names));
                cities.pops.push(p.pop);
                cities.pos.push((p.lon, p.lat));
                cities.kinds.push(p.kind);
                pts.push(CityPt { xy: [p.lon * COS_LAT(), p.lat], idx });
            }
        }
        cities.tree = RTree::bulk_load(pts);
        let munis = std::mem::take(&mut st.munis)
            .into_iter()
            .map(|m| {
                let segs: Vec<Vec<[i32; 2]>> = m
                    .ways
                    .iter()
                    .filter_map(|w| council_ways.get(w))
                    .map(|s| resolve(*s, &st.arena, &needed, &coords).into_iter().map(|(x, y)| [x, y]).collect())
                    .collect();
                (m.names, crate::routing::areas::stitch(segs).0)
            })
            .filter(|(_, rings)| !rings.is_empty())
            .collect();
        cities.set_munis(munis);
        log::info!("geocode municipal boundaries matched to towns: {}", cities.munis.len());
    }
    // regional councils: at the council offices when mapped, else at the settlement nearest the
    // middle of the council, else at a point inside the boundary
    {
        let settlements: FxHashSet<String> =
            pfs.iter().filter(|p| matches!(p.kind, "city" | "town" | "village" | "hamlet")).map(|p| canon(p.names.primary())).collect();
        let mut added = 0usize;
        for c in &st.councils {
            let segs: Vec<Vec<[i32; 2]>> = c
                .ways
                .iter()
                .filter_map(|w| council_ways.get(w))
                .map(|s| resolve(*s, &st.arena, &needed, &coords).into_iter().map(|(x, y)| [x, y]).collect())
                .collect();
            let (rings, _) = crate::routing::areas::stitch(segs);
            let Some(mid) = rings_centroid(&rings) else { continue };
            let offices = st
                .pois
                .iter()
                .filter(|p| matches!(st.strs.vec[p.cat as usize].as_str(), "townhall" | "government"))
                .filter(|p| p.names.he.contains(COUNCIL_HE) && p.names.he.contains(c.names.he.as_str()))
                .filter_map(|p| p.pos.or_else(|| centroid(&resolve(p.refs, &st.arena, &needed, &coords))))
                .find(|p| in_rings(&rings, *p));
            let dist = |p: (f64, f64)| ((p.0 - mid.0) * COS_LAT()).hypot(p.1 - mid.1);
            let town = || {
                pfs.iter()
                    .filter(|p| matches!(p.kind, "city" | "town" | "village" | "hamlet") && in_rings(&rings, (p.lon, p.lat)))
                    .map(|p| (p.lon, p.lat))
                    .min_by(|a, b| dist(*a).total_cmp(&dist(*b)))
            };
            let inside = || if in_rings(&rings, mid) { Some(mid) } else { interior_point(&rings, mid) };
            let Some((lon, lat)) = offices.or_else(town).or_else(inside) else { continue };
            // a settlement of the same name ("גזר", "מגידו") ranks before its council
            let pop = if settlements.contains(&canon(&c.names.he)) { 100 } else { 8_000 };
            pfs.push(PlaceFinal { names: c.names.clone(), kind: "region", pop, lon, lat, info: c.info.clone(), alt: c.full.clone() });
            added += 1;
        }
        log::info!("geocode regional councils: {added} of {}", st.councils.len());
    }
    let city_name = |c: Option<usize>| -> String { c.map(|i| cities.names[i].clone()).unwrap_or_default() };
    let city_pop = |c: Option<usize>| -> i64 { c.map(|i| cities.pops[i]).unwrap_or(0) };
    // landmarks rank by the size of their town ("כיכר רבין" in Tel Aviv before a street in Eilat)
    for p in pfs.iter_mut().filter(|p| p.kind == "landmark") {
        p.pop = city_pop(cities.at(p.lon, p.lat)).max(500);
    }

    // ---- streets
    struct Acc {
        names: Names,
        city: Option<usize>,
        ways: Vec<Vec<(i32, i32)>>,
        sx: f64,
        sy: f64,
        n: u64,
        bbox: [i32; 4], // minlon minlat maxlon maxlat
    }
    let mut accs: FxHashMap<(String, Option<usize>), Acc> = FxHashMap::default();
    let city_by_name: FxHashMap<&str, usize> = cities.names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    for sr in &st.streets {
        let pts = resolve(sr.refs, &st.arena, &needed, &coords);
        if pts.len() < 2 {
            continue;
        }
        let key = canon(sr.names.primary());
        if key.is_empty() {
            continue;
        }
        let mid = pts[pts.len() / 2];
        // a town named on the way itself (OsmAnd imports) wins over the nearest town centre
        let tagged = sr.city.and_then(|c| city_by_name.get(st.strs.vec[c as usize].as_str()).copied());
        let city = tagged.or_else(|| cities.at(mid.0 as f64 / E7, mid.1 as f64 / E7));
        let simp = simplify(&pts);
        let acc = accs.entry((key, city)).or_insert_with(|| Acc {
            names: sr.names.clone(),
            city,
            ways: vec![],
            sx: 0.0,
            sy: 0.0,
            n: 0,
            bbox: [i32::MAX, i32::MAX, i32::MIN, i32::MIN],
        });
        for q in &simp {
            acc.sx += q.0 as f64;
            acc.sy += q.1 as f64;
            acc.n += 1;
            acc.bbox[0] = acc.bbox[0].min(q.0);
            acc.bbox[1] = acc.bbox[1].min(q.1);
            acc.bbox[2] = acc.bbox[2].max(q.0);
            acc.bbox[3] = acc.bbox[3].max(q.1);
        }
        if acc.names.en.is_empty() {
            acc.names.en = sr.names.en.clone();
        }
        acc.ways.push(simp);
    }
    let mut street_list: Vec<Acc> = accs.into_values().collect();
    street_list.sort_by(|a, b| {
        city_pop(b.city)
            .cmp(&city_pop(a.city))
            .then_with(|| a.names.primary().cmp(b.names.primary()))
    });
    if !p(60, "כתיבת מסד הנתונים") {
        bail!("cancelled");
    }

    // ---- database
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    for ext in ["", "-journal", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", out.display(), ext));
    }
    let mut conn = Connection::open(out).with_context(|| format!("create {}", out.display()))?;
    let _: String = conn.query_row("PRAGMA journal_mode=OFF", [], |r| r.get(0))?;
    conn.execute_batch("PRAGMA synchronous=OFF; PRAGMA cache_size=-300000; PRAGMA temp_store=MEMORY;")?;
    conn.execute_batch(SCHEMA)?;
    let tx = conn.transaction()?;

    // Wikipedia tags met on the way (fetched at the end when `fetch_wiki`)
    let mut wiki_tags: Vec<(String, Option<String>)> = Vec::new();

    // places
    let mut n_places = 0u64;
    {
        let mut ins = tx.prepare("INSERT INTO places(id,name_he,name_en,name_ar,kind,lon,lat,population,city,info) VALUES (?,?,?,?,?,?,?,?,?,?)")?;
        let mut fts = tx.prepare("INSERT INTO places_fts(rowid, search) VALUES (?,?)")?;
        for (i, pl) in pfs.iter().enumerate() {
            let id = i as i64 + 1;
            let city = if matches!(pl.kind, "city" | "town" | "village" | "hamlet") {
                String::new()
            } else if pl.kind == "region" {
                // shown as "עמק חפר, מועצה אזורית"; never the town nearest its label point
                COUNCIL_HE.to_string()
            } else {
                city_name(cities.at(pl.lon, pl.lat))
            };
            ins.execute(params![id, pl.names.he, pl.names.en, pl.names.ar, pl.kind, pl.lon, pl.lat, pl.pop, city, pl.info.to_json()])?;
            let [a, b, c] = pl.names.all();
            fts.execute(params![id, index_tokens(&[a, b, c, &city, &pl.alt])])?;
            if let Some(w) = &pl.info.wikipedia {
                wiki_tags.push((w.clone(), pl.info.wikidata.clone()));
            }
            n_places += 1;
        }
    }

    // streets
    let mut n_streets = 0u64;
    let mut n_syn = 0u64;
    {
        let mut ins = tx.prepare("INSERT INTO streets(id,name,city,ckey,city_key,lon,lat,minlon,minlat,maxlon,maxlat,geom) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)")?;
        let mut fts = tx.prepare("INSERT INTO streets_fts(rowid, search) VALUES (?,?)")?;
        let mut tri = tx.prepare("INSERT INTO streets_tri(rowid, k) VALUES (?,?)")?;
        let mut syn_ins = tx.prepare("INSERT INTO street_syn(city_key, alias, ckey) VALUES (?,?,?)")?;
        // official street names and their synonyms per town (data.gov.il), keyed by the
        // spelling-folded town and street so "קריית" / "קרית" and "תל אביב - יפו" / "תל אביב–יפו" meet
        let mut syn_idx: FxHashMap<(String, String), usize> = FxHashMap::default();
        for (gi, g) in syn.iter().enumerate() {
            let ck = syn_key(&g.city);
            for n in &g.names {
                syn_idx.entry((ck.clone(), syn_key(n))).or_insert(gi);
            }
        }
        let mut rt = tx.prepare("INSERT INTO streets_rt(id,minlon,maxlon,minlat,maxlat) VALUES (?,?,?,?,?)")?;
        for (i, a) in street_list.iter().enumerate() {
            let id = i as i64 + 1;
            let (mx, my) = (a.sx / a.n as f64, a.sy / a.n as f64);
            // representative point = simplified vertex nearest to the mean (lies on the road)
            let mut best = (f64::MAX, (0i32, 0i32));
            for w in &a.ways {
                for q in w {
                    let d = (q.0 as f64 - mx).powi(2) + (q.1 as f64 - my).powi(2);
                    if d < best.0 {
                        best = (d, *q);
                    }
                }
            }
            let (lon, lat) = (best.1 .0 as f64 / E7, best.1 .1 as f64 / E7);
            let city = city_name(a.city);
            let name = name_of(&a.names);
            let [h, e, r] = a.names.all();
            let (minlon, minlat, maxlon, maxlat) =
                (a.bbox[0] as f64 / E7, a.bbox[1] as f64 / E7, a.bbox[2] as f64 / E7, a.bbox[3] as f64 / E7);
            ins.execute(params![
                id,
                name,
                city,
                canon(&name),
                canon(&city),
                lon,
                lat,
                minlon,
                minlat,
                maxlon,
                maxlat,
                encode_geom(&a.ways)
            ])?;
            let ckey = canon(&name);
            let others: Vec<&str> = syn_idx
                .get(&(syn_key(&city), syn_key(&name)))
                .map(|&gi| syn[gi].names.iter().map(String::as_str).filter(|n| canon(n) != ckey).collect())
                .unwrap_or_default();
            // the other official names find this street in free text too
            let mut idx_names: Vec<&str> = vec![h, e, r, &city];
            idx_names.extend(others.iter().copied());
            fts.execute(params![id, index_tokens(&idx_names)])?;
            for o in &others {
                syn_ins.execute(params![canon(&city), canon(o), ckey])?;
                n_syn += 1;
            }
            tri.execute(params![id, tri_key(&ckey)])?;
            rt.execute(params![id, minlon, maxlon, minlat, maxlat])?;
            n_streets += 1;
        }
    }
    if !p(70, "שמירת כתובות") {
        bail!("cancelled");
    }

    // addresses (+ the numbers of OSM interpolation ways between their address nodes)
    let mut n_addrs = 0u64;
    let mut n_interp = 0u64;
    {
        let generated = interpolate(&st, &needed, &coords);
        let mut ins = tx.prepare("INSERT INTO addresses(street,housenumber,housenumber_num,city,lon,lat,street_key,hn_key,src) VALUES (?,?,?,?,?,?,?,?,?)")?;
        let mut seen: FxHashSet<u64> = FxHashSet::default();
        let mut canon_cache: FxHashMap<u32, String> = FxHashMap::default();
        for ar in st.addrs.iter().chain(generated.iter()) {
            let pos = match ar.pos {
                Some(p) => Some(p),
                None => centroid(&resolve(ar.refs, &st.arena, &needed, &coords)),
            };
            let Some((lon, lat)) = pos else { continue };
            let street = &st.strs.vec[ar.street as usize];
            let skey = canon_cache.entry(ar.street).or_insert_with(|| canon(street)).clone();
            if skey.is_empty() {
                continue;
            }
            let city = match ar.city {
                Some(c) => st.strs.vec[c as usize].clone(),
                None => city_name(cities.at(lon, lat)),
            };
            let (hk, hnum) = housenumber_key(&ar.hn);
            if hk.is_empty() {
                continue;
            }
            let h = hash_key(&(&skey, &hk, canon(&city), (lon * 2000.0) as i64, (lat * 2000.0) as i64));
            if !seen.insert(h) {
                continue;
            }
            ins.execute(params![street, &*ar.hn, hnum, city, lon, lat, skey, hk, ar.src])?;
            n_addrs += 1;
            n_interp += u64::from(ar.src);
        }
    }
    if !p(80, "שמירת נקודות עניין") {
        bail!("cancelled");
    }

    // pois
    let mut n_pois = 0u64;
    let mut n_biz = 0usize;
    {
        struct PoiFinal {
            names: Names,
            cat: u32,
            hours: Option<Box<str>>,
            kosher: bool,
            lon: f64,
            lat: f64,
            city: Option<usize>,
            info: PoiInfo,
            alt: String,
            /// a business page (Overture): shown on the map after everything else around it
            low: bool,
        }
        let mut list: Vec<PoiFinal> = Vec::new();
        let mut seen: FxHashSet<u64> = FxHashSet::default();
        for pr in &st.pois {
            let pos = match pr.pos {
                Some(p) => Some(p),
                None => centroid(&resolve(pr.refs, &st.arena, &needed, &coords)),
            };
            let Some((lon, lat)) = pos else { continue };
            let h = hash_key(&(canon(pr.names.primary()), pr.cat, (lon * 1000.0) as i64, (lat * 1000.0) as i64));
            if !seen.insert(h) {
                continue;
            }
            list.push(PoiFinal {
                names: pr.names.clone(),
                cat: pr.cat,
                hours: pr.hours.clone(),
                kosher: pr.kosher,
                lon,
                lat,
                city: cities.at(lon, lat),
                info: pr.info.clone(),
                alt: pr.alt.clone(),
                low: false,
            });
        }
        // open-data points: skip those OSM already has (same category, neighbouring ~100 m cell)
        let cell = |lon: f64, lat: f64| ((lon * 1000.0).floor() as i64, (lat * 1000.0).floor() as i64);
        let mut osm_cells: FxHashMap<(u32, i64, i64), Vec<usize>> = FxHashMap::default();
        for (i, f) in list.iter().enumerate() {
            let (x, y) = cell(f.lon, f.lat);
            osm_cells.entry((f.cat, x, y)).or_default().push(i);
        }
        // Register records are distinct entries (several banks share a building, a register lists
        // each kindergarten of a complex): only an identical name in the same ~100 m is a repeat.
        let mut ext_seen: FxHashSet<(u32, String, i64, i64)> = FxHashSet::default();
        let (mut n_extra, mut n_enriched) = (0usize, 0usize);
        for e in extra {
            if super::categories::named_hidden(&e.name) {
                continue;
            }
            let cat = st.strs.id(e.cat);
            let (x, y) = cell(e.lon, e.lat);
            if !ext_seen.insert((cat, canon(&e.name), x, y)) {
                continue;
            }
            // antennas: every registered site counts (several operators often share a roof)
            let own_sites = e.cat.starts_with("antenna");
            // banks: an OSM bank nearby is the same branch only if it is not another bank's
            let ext_bank = (e.cat == "bank").then(|| super::datagov::bank_key(&e.name)).flatten();
            let same = |i: usize| match ext_bank {
                Some(k) => super::datagov::bank_key(list[i].names.primary()).is_none_or(|o| o == k),
                None => true,
            };
            let near = if own_sites {
                None
            } else {
                (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))).find_map(|(dx, dy)| osm_cells.get(&(cat, x + dx, y + dy)).and_then(|v| v.iter().copied().find(|&i| same(i))))
            };
            if let Some(i) = near {
                // OSM has it: the register only fills in what OSM lacks (brand, phone, address)
                if let Some(info) = &e.info {
                    let before = list[i].info.clone();
                    list[i].info.fill_from(info);
                    if list[i].info != before {
                        n_enriched += 1;
                        if let Some(b) = info.brand.as_ref().filter(|b| !list[i].alt.contains(b.as_str())) {
                            list[i].alt.push(' ');
                            list[i].alt.push_str(b);
                        }
                    }
                }
                continue;
            }
            let names = Names { he: e.name.clone(), ..Default::default() };
            let info = e.info.clone().unwrap_or_default();
            let mut alt: Vec<String> = [&info.brand, &info.operator].into_iter().flatten().cloned().collect();
            if let Some(k) = info.phone.as_deref().and_then(phone_key) {
                alt.push(k);
            }
            list.push(PoiFinal { names, cat, hours: None, kosher: false, lon: e.lon, lat: e.lat, city: cities.at(e.lon, e.lat), info, alt: alt.join(" "), low: false });
            n_extra += 1;
        }
        if n_enriched > 0 {
            log::info!("geocode: {n_enriched} OSM points completed from open-data registers");
        }
        if !extra.is_empty() {
            log::info!("geocode: {n_extra} of {} open-data points added (the rest are in OSM)", extra.len());
        }
        // Businesses of Overture Maps (overture.rs), most certain first. OSM and the registers
        // win: a point of the same name or phone within ~150 m is the same business and only
        // gets the details it lacks; several pages of one business collapse into the first.
        if !biz.places.is_empty() {
            let name_key = |s: &str| canon_tokens(&tokens(s));
            let mut keys: Vec<Vec<Vec<String>>> = Vec::with_capacity(list.len() + biz.places.len());
            let mut phones: Vec<Option<String>> = Vec::with_capacity(list.len() + biz.places.len());
            let mut cells: FxHashMap<(i64, i64), Vec<usize>> = FxHashMap::default();
            for (i, f) in list.iter().enumerate() {
                // antennas and cameras carry an operator's name; they are no business
                let cat = &st.strs.vec[f.cat as usize];
                let own = cat.starts_with("antenna") || cat.ends_with("_camera");
                keys.push(if own { Vec::new() } else { f.names.all().iter().map(|n| name_key(n)).filter(|k| !k.is_empty()).collect() });
                phones.push(if own { None } else { f.info.phone.as_deref().and_then(phone_key) });
                if !own {
                    cells.entry(cell(f.lon, f.lat)).or_default().push(i);
                }
            }
            let n_before = list.len();
            let mut n_enriched = 0usize;
            for b in &biz.places {
                let key = name_key(&b.name);
                let phone = b.info.phone.as_deref().and_then(phone_key);
                let (x, y) = cell(b.lon, b.lat);
                let twin = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))).find_map(|(dx, dy)| {
                    cells.get(&(x + dx, y + dy))?.iter().copied().find(|&i| (phone.is_some() && phones[i] == phone) || keys[i].iter().any(|k| same_name(k, &key)))
                });
                if let Some(i) = twin {
                    if i < n_before {
                        let before = list[i].info.clone();
                        list[i].info.fill_from(&b.info);
                        if list[i].info != before {
                            n_enriched += 1;
                            if phones[i].is_none() {
                                if let Some(k) = &phone {
                                    list[i].alt.push(' ');
                                    list[i].alt.push_str(k);
                                }
                                phones[i] = phone;
                            }
                        }
                    }
                    continue;
                }
                let mut names = Names::default();
                if b.name.chars().any(|c| ('\u{05d0}'..='\u{05ea}').contains(&c)) {
                    names.he = b.name.clone();
                } else if has_arabic(&b.name) {
                    names.ar = b.name.clone();
                } else {
                    names.en = b.name.clone();
                }
                let alt: Vec<&str> = [b.info.brand.as_deref(), phone.as_deref()].into_iter().flatten().collect();
                let cat = st.strs.id(b.cat);
                cells.entry((x, y)).or_default().push(list.len());
                list.push(PoiFinal { names, cat, hours: None, kosher: false, lon: b.lon, lat: b.lat, city: cities.at(b.lon, b.lat), info: b.info.clone(), alt: alt.join(" "), low: true });
                keys.push(vec![key]);
                phones.push(phone);
                n_biz += 1;
            }
            log::info!("geocode: Overture {}: {n_biz} businesses added, {n_enriched} existing points completed, {} already listed", biz.release, biz.places.len() - n_biz);
        }
        list.sort_by_key(|p| std::cmp::Reverse(city_pop(p.city)));
        // lowest zoom at which each POI shows on the map layer (see thin.rs)
        let t_thin = Instant::now();
        let thin_pts: Vec<super::thin::ThinPt> = list
            .iter()
            .map(|f| super::thin::ThinPt {
                lon: f.lon,
                lat: f.lat,
                importance: super::thin::importance(&st.strs.vec[f.cat as usize], !f.names.primary().is_empty(), city_pop(f.city)) - if f.low { 8.0 } else { 0.0 },
            })
            .collect();
        let minzoom = super::thin::minzooms(&thin_pts);
        log::info!("geocode: POI thinning of {} points in {:?}", list.len(), t_thin.elapsed());
        let mut ins = tx.prepare("INSERT INTO pois(id,name,category,lon,lat,city,hours,flags,minzoom,info) VALUES (?,?,?,?,?,?,?,?,?,?)")?;
        let mut fts = tx.prepare("INSERT INTO pois_fts(rowid, search) VALUES (?,?)")?;
        let mut rt = tx.prepare("INSERT INTO pois_rt(id,minlon,maxlon,minlat,maxlat) VALUES (?,?,?,?,?)")?;
        for (i, f) in list.iter().enumerate() {
            let id = i as i64 + 1;
            let city = city_name(f.city);
            let [h, e, r] = f.names.all();
            let cat = &st.strs.vec[f.cat as usize];
            let mut info = f.info.clone();
            if let Some(a) = info.address.as_mut() {
                if !a.contains(',') && !city.is_empty() {
                    a.push_str(", ");
                    a.push_str(&city);
                }
            }
            if let Some(w) = &info.wikipedia {
                wiki_tags.push((w.clone(), info.wikidata.clone()));
            }
            ins.execute(params![id, name_of(&f.names), cat, f.lon, f.lat, city, f.hours.as_deref(), i64::from(f.kosher), minzoom[i], info.to_json()])?;
            // the Hebrew category label is searchable too ("בית כנסת הגדול" finds synagogues), and
            // the other names, brand, operator and phone of the place
            let label = super::categories::label(cat);
            fts.execute(params![id, index_tokens(&[h, e, r, &city, &label, &f.alt])])?;
            rt.execute(params![id, f.lon, f.lon, f.lat, f.lat])?;
            n_pois += 1;
        }
    }
    // offline Wikipedia summaries of the tagged places (Israel build; skipped when offline)
    let mut n_wiki = 0usize;
    if fetch_wiki && !wiki_tags.is_empty() {
        if !p(85, "תקצירי ויקיפדיה") {
            bail!("cancelled");
        }
        let rows = super::wiki::fetch(&wiki_tags, &|m| {
            progress(ProgressPhase::Processing, 86, 100, m);
        });
        let mut ins = tx.prepare("INSERT OR REPLACE INTO wiki(tag,title,extract,url,lang) VALUES (?,?,?,?,?)")?;
        let mut qid = tx.prepare("INSERT OR REPLACE INTO wiki_qid(qid,tag) VALUES (?,?)")?;
        for r in &rows {
            ins.execute(params![r.tag, r.title, r.extract, r.url, r.lang])?;
            if let Some(q) = &r.qid {
                qid.execute(params![q, r.tag])?;
            }
        }
        n_wiki = rows.len();
    }
    if !p(88, "יצירת אינדקסים לחיפוש") {
        bail!("cancelled");
    }

    tx.execute(
        "INSERT INTO meta(key,value) VALUES ('version',?1),('built_iso',?2),('places',?3),('streets',?4),('addresses',?5),('pois',?6),('street_synonyms',?7),('build_rev',?8),('interpolated_addresses',?9),('wiki',?10)",
        params![
            SCHEMA_VERSION,
            chrono::Utc::now().to_rfc3339(),
            n_places.to_string(),
            n_streets.to_string(),
            n_addrs.to_string(),
            n_pois.to_string(),
            n_syn.to_string(),
            BUILD_REV.to_string(),
            n_interp.to_string(),
            n_wiki.to_string()
        ],
    )?;
    if !biz.release.is_empty() {
        tx.execute("INSERT INTO meta(key,value) VALUES ('overture',?1),('overture_pois',?2)", params![biz.release, n_biz.to_string()])?;
    }
    tx.commit()?;
    conn.execute_batch(
        "CREATE INDEX idx_addr_street ON addresses(street_key, hn_key);
         CREATE INDEX idx_addr_ll ON addresses(lat, lon);
         CREATE INDEX idx_streets_ckey ON streets(ckey);
         CREATE INDEX idx_street_syn ON street_syn(alias);
         INSERT INTO places_fts(places_fts) VALUES('optimize');
         INSERT INTO streets_fts(streets_fts) VALUES('optimize');
         INSERT INTO pois_fts(pois_fts) VALUES('optimize');
         INSERT INTO streets_tri(streets_tri) VALUES('optimize');",
    )?;
    if !p(94, "דחיסת מסד הנתונים") {
        bail!("cancelled");
    }
    conn.execute_batch("VACUUM;")?;
    drop(conn);
    log::info!(
        "geocode built in {:?}: places {n_places} streets {n_streets} (synonym links {n_syn}) addrs {n_addrs} (interpolated {n_interp}) pois {n_pois} wiki {n_wiki}",
        t0.elapsed()
    );
    progress(ProgressPhase::Finalizing, 100, 100, "אינדקס הכתובות מוכן");
    Ok(())
}

#[cfg(test)]
mod real_data {
    /// Build the address index from the installed OSM extract into a temp file (no network, no
    /// data.gov.il points) and query it: `cargo test --release --features cli --lib
    /// build_real_geocoder -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn build_real_geocoder() {
        let root = crate::paths::DataPaths::default_root();
        let pbf = root.join("downloads").join("israel-and-palestine-latest.osm.pbf");
        let out = std::env::temp_dir().join("mo-geocode-test.sqlite");
        let syn = crate::geocode::datagov::fetch_street_synonyms(&|m| println!("{m}"));
        let t0 = std::time::Instant::now();
        super::build_at(&pbf, &out, 31.5, &[], &Default::default(), &syn, false, &|_, _, _, _| true).unwrap();
        println!("built in {:?}, {} MB", t0.elapsed(), std::fs::metadata(&out).unwrap().len() / 1_000_000);
        let g = crate::geocode::open(&out).unwrap();
        for q in ["כביש 6", "כביש 443", "דרך 1", "כביש 90", "הרצל 12 תל אביב", "עמק חפר", "מועצה אזורית עמק חפר", "מטה יהודה", "גזר", "מגידו", "Emek Hefer"] {
            let r = g.search(q, Some([34.78, 32.08]), 5).unwrap();
            println!("== {q}");
            for x in &r {
                println!("  {:?} {} {:?} {:?} ({:.5},{:.5})", x.kind, x.name, x.city, x.category, x.lon, x.lat);
            }
        }
        // a regional council's name must not fall to a same-named street in some town
        let r = g.search("עמק חפר", Some([35.04, 31.93]), 5).unwrap();
        assert_eq!(r[0].category.as_deref(), Some("region"), "{:?}", r[0].name);
        // north Jerusalem lies inside the municipal boundary: never א-ראם / ענאתא, the nearer
        // town centres
        for q in ["שדרות נווה יעקב", "משה דיין", "שדרות פסגת זאב"] {
            let r = g.search(q, Some([35.24, 31.85]), 3).unwrap();
            println!("== {q}: {:?}", r.iter().map(|x| (&x.name, &x.city)).collect::<Vec<_>>());
            assert_eq!(r[0].city.as_deref(), Some("ירושלים"), "{q}");
        }
    }
}

#[cfg(test)]
mod council_tests {
    use super::*;

    fn tags<'a>(v: &'a [(&'a str, &'a str)]) -> impl Iterator<Item = (&'a str, &'a str)> {
        v.iter().copied()
    }

    #[test]
    fn council_names_strip_the_prefix() {
        let t = [("boundary", "administrative"), ("admin_level", "8"), ("name", "מועצה אזורית עמק חפר"), ("name:en", "Emek Hefer Regional Council")];
        let (n, full, _) = council_names(tags(&t)).unwrap();
        assert_eq!(n.he, "עמק חפר");
        assert_eq!(n.en, "Emek Hefer");
        assert!(full.contains("מועצה אזורית עמק חפר"));
        // Hebrew name only in name:he (Arabic `name`)
        let t = [("boundary", "administrative"), ("admin_level", "8"), ("name", "مجلس إقليمي"), ("name:he", "מועצה אזורית אל-קסום")];
        assert_eq!(council_names(tags(&t)).unwrap().0.he, "אל-קסום");
        // cities / local councils and other levels are not councils
        assert!(council_names(tags(&[("boundary", "administrative"), ("admin_level", "8"), ("name", "נתניה")])).is_none());
        assert!(council_names(tags(&[("boundary", "administrative"), ("admin_level", "6"), ("name", "מועצה אזורית גולן")])).is_none());
    }

    #[test]
    fn interior_point_of_a_concave_ring() {
        // a "U": its centroid lies in the notch, outside the ring
        let s = |x: f64, y: f64| [(x * E7) as i32, (y * E7) as i32];
        let ring = vec![s(0.0, 0.0), s(3.0, 0.0), s(3.0, 3.0), s(2.0, 3.0), s(2.0, 1.0), s(1.0, 1.0), s(1.0, 3.0), s(0.0, 3.0), s(0.0, 0.0)];
        let rings = vec![ring];
        let c = rings_centroid(&rings).unwrap();
        assert!(!in_rings(&rings, c), "{c:?}");
        let p = interior_point(&rings, c).unwrap();
        assert!(in_rings(&rings, p), "{p:?}");
        assert!(in_rings(&rings, (0.5, 0.5)) && !in_rings(&rings, (1.5, 2.0)));
    }
}
