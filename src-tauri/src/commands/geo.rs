//! Geocoding: address / place search, reverse geocoding, POI map layer.
//!
//! Owner: R4 (geocode stream).
#[allow(unused_imports)]
use super::prelude::*;

// ---------------------------------------------------------------- Nedarim Plus synagogues

/// The Nedarim Plus synagogues (weekly prayer-times snapshot) that no point of the Israel address
/// index stands for – OpenStreetMap misses many. Empty when the snapshot is not installed.
fn extra_synagogues(st: &AppState) -> Arc<Vec<crate::data::minyanim::MosadPoint>> {
    let paths = st.paths();
    if !paths.minyanim_file().exists() {
        return Arc::new(Vec::new());
    }
    let gfile = paths.geocode_file();
    let key = std::fs::metadata(&gfile).and_then(|m| m.modified()).map(|t| format!("{}:{t:?}", gfile.display())).unwrap_or_default();
    let worship = ["place_of_worship", "school", "college"];
    let res = st.with_geocoder(|g| {
        crate::data::minyanim::uncovered(&paths, &key, &|lon, lat, r| {
            let (dlat, dlon) = (r / 111_000.0, r / (111_320.0 * lat.to_radians().cos().max(0.2)));
            g.pois_in_bbox(&worship, [lon - dlon, lat - dlat, lon + dlon, lat + dlat], 200, None)
                .unwrap_or_default()
                .into_iter()
                .map(|p| {
                    let w = p.category.as_deref().is_some_and(|c| c.starts_with("place_of_worship"));
                    (p.name, p.lon, p.lat, w)
                })
                .collect()
        })
    });
    match res {
        Ok(v) => v,
        // no address index: every synagogue of the snapshot is new
        Err(e) if e.to_string() == "NO_GEOCODE_DATA" => crate::data::minyanim::uncovered(&paths, "", &|_, _, _| Vec::new()).unwrap_or_default(),
        Err(e) => {
            log::warn!("Nedarim Plus synagogues: {e:#}");
            Arc::new(Vec::new())
        }
    }
}

fn mosad_result(m: &crate::data::minyanim::MosadPoint, score: f64) -> GeoResult {
    GeoResult {
        id: format!("mosad:{}", m.id),
        name: m.name.clone(),
        kind: GeoKind::Poi,
        precision: GeoPrecision::Exact,
        lon: m.lon,
        lat: m.lat,
        city: None,
        street: None,
        house_number: None,
        score,
        extra: Some(Box::new(GeoExtra { category_label: Some("בית כנסת".into()), address: m.address.clone(), ..Default::default() })),
        category: Some("place_of_worship:jewish".into()),
    }
}

/// Words of a search for synagogue names: lower case, quote marks dropped ("הש\"ס" = "השס").
fn fold_words(s: &str) -> Vec<String> {
    s.split(|c: char| c.is_whitespace() || c == ',' || c == '-')
        .map(|w| w.chars().filter(|c| !matches!(c, '"' | '\'' |'״' | '׳' | '`')).collect::<String>().to_lowercase())
        .filter(|w| w.chars().count() >= 2)
        .collect()
}

/// Nedarim Plus synagogues whose name + address hold every word of the query (at most `max`,
/// nearest to `near` first).
fn search_synagogues(st: &AppState, q: &str, near: Option<LonLat>, max: usize) -> Vec<GeoResult> {
    let words = fold_words(q);
    if words.is_empty() {
        return Vec::new();
    }
    let list = extra_synagogues(st);
    let mut hits: Vec<(f64, &crate::data::minyanim::MosadPoint)> = list
        .iter()
        .filter(|m| {
            let hay = fold_words(&format!("{} {}", m.name, m.address.as_deref().unwrap_or(""))).join(" ");
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|m| (near.map_or(0.0, |p| (p[0] - m.lon).hypot(p[1] - m.lat)), m))
        .collect();
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits.into_iter().take(max).map(|(_, m)| mosad_result(m, 50.0)).collect()
}

// ---------------------------------------------------------------- geocoding

/// Typed coordinates in any supported format; bare numbers that fit both ways are read in the
/// order that lands in Israel or a downloaded country.
fn parse_coords(st: &AppState, q: &str, near: Option<LonLat>) -> Option<crate::coords::ParsedCoord> {
    let regions = st.region_geocoders();
    let known = |lon: f64, lat: f64| {
        let inb = |b: &[f64; 4]| lon >= b[0] && lon <= b[2] && lat >= b[1] && lat <= b[3];
        inb(&crate::paths::BBOX_ISRAEL) || regions.iter().any(|(_, _, b)| inb(b))
    };
    crate::coords::parse(q, near, &known)
}

/// The search behind `geocode_search` / `geocode_batch`: coordinates, Israel and every downloaded
/// country (the area around `near` first, the others interleaved after it), transit stops.
fn search_all(st: &Arc<AppState>, query: &str, near: Option<LonLat>, limit: usize) -> R<Vec<GeoResult>> {
    let q = query.trim().to_string();
    if q.is_empty() {
        return Ok(vec![]);
    }
    if let Some(c) = parse_coords(st, &q, near) {
        return Ok(vec![crate::geocode::coord_result(&c)]);
    }
    let mut out: Vec<GeoResult> = Vec::new();
    let regions = st.region_geocoders();
    let in_box = |b: &[f64; 4], p: &LonLat| p[0] >= b[0] && p[0] <= b[2] && p[1] >= b[1] && p[1] <= b[3];
    let mut groups: Vec<(bool, Vec<GeoResult>)> = Vec::new();
    let mut no_index = false;
    match st.with_geocoder(|g| g.search(&q, near, limit)) {
        Ok(v) => groups.push((near.is_none_or(|p| in_box(&crate::paths::BBOX_ISRAEL, &p)), v)),
        Err(e) if e.to_string() == "NO_GEOCODE_DATA" => {
            no_index = true;
            // no local address index: search online (Photon / OSM) unless the user chose
            // offline-only; a failure just leaves the online results out
            if st.settings.read().routing_mode != "offline" {
                match crate::online::photon::search(&q, near, limit) {
                    Ok(v) => {
                        no_index = v.is_empty();
                        groups.push((true, v));
                    }
                    Err(e) => log::info!("online search (no local index): {e:#}"),
                }
            }
        }
        Err(e) if regions.is_empty() => return Err(err(e)),
        Err(e) => log::warn!("geocode (Israel): {e:#}"),
    }
    for (id, path, bbox) in &regions {
        match st.with_region_geocoder(path, |g| g.search(&q, near, limit)) {
            Ok(v) => groups.push((near.is_some_and(|p| in_box(bbox, &p)), v)),
            Err(e) => log::warn!("geocode ({id}): {e:#}"),
        }
    }
    groups.sort_by_key(|(primary, _)| !*primary);
    let mut iters: Vec<std::vec::IntoIter<GeoResult>> = Vec::new();
    for (primary, v) in groups {
        if primary {
            out.extend(v);
        } else {
            iters.push(v.into_iter());
        }
    }
    while out.len() < limit * 2 && !iters.is_empty() {
        iters.retain_mut(|it| match it.next() {
            Some(r) => {
                out.push(r);
                true
            }
            None => false,
        });
    }
    // synagogues known only to Nedarim Plus (prayer times), after the index's own results
    if out.len() < limit * 2 {
        let room = (limit * 2 - out.len()).min(5);
        out.extend(search_synagogues(st, &q, near, room));
    }
    // the same area installed twice (e.g. from Geofabrik and from OsmAnd, "keep both"): one
    // result per name and place
    dedupe_results(&mut out);
    // Transit stops by name / stop code. The model is loaded in the background on first
    // use so a search never waits for it; until then results simply have no stops.
    let stops = match st.transit.read().clone() {
        Some(t) => t.search_stops(&q, near, 5),
        None => {
            st.transit_load_background();
            Vec::new()
        }
    };
    let merged = crate::geocode::merge_with_stops(out, stops, limit);
    // nothing to search in at all: tell the UI so it can point at the Data panel
    if merged.is_empty() && no_index && regions.is_empty() {
        return Err(AppError::from("NO_GEOCODE_DATA"));
    }
    Ok(merged)
}

/// Drop results with the same name (and house number) as an earlier one less than ~40 m away.
fn dedupe_results(v: &mut Vec<GeoResult>) {
    let mut kept: Vec<GeoResult> = Vec::with_capacity(v.len());
    for r in v.drain(..) {
        let near = |a: &GeoResult| (a.lat - r.lat).abs() < 0.0004 && ((a.lon - r.lon) * r.lat.to_radians().cos()).abs() < 0.0004;
        let dup = kept.iter().any(|a| near(a) && a.name.eq_ignore_ascii_case(&r.name) && a.house_number == r.house_number);
        if !dup {
            kept.push(r);
        }
    }
    *v = kept;
}

#[tauri::command]
pub async fn geocode_search(
    state: State<'_, Arc<AppState>>,
    query: String,
    near: Option<LonLat>,
    limit: Option<usize>,
) -> R<Vec<GeoResult>> {
    let st = state.inner().clone();
    let limit = limit.unwrap_or(10).clamp(1, 50);
    tauri::async_runtime::spawn_blocking(move || search_all(&st, &query, near, limit)).await.map_err(err)?
}

/// Best result of each query (CSV import of an address list); None where nothing was found.
/// At most 5000 queries per call.
#[tauri::command]
pub async fn geocode_batch(state: State<'_, Arc<AppState>>, queries: Vec<String>, near: Option<LonLat>) -> R<Vec<Option<GeoResult>>> {
    let st = state.inner().clone();
    if queries.len() > 5000 {
        return Err(AppError::new("TOO_MANY_QUERIES", format!("TOO_MANY_QUERIES: {} (max 5000)", queries.len())));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::with_capacity(queries.len());
        for q in &queries {
            // one bad line must not fail the whole list
            out.push(search_all(&st, q, near, 1).ok().and_then(|v| v.into_iter().next()));
        }
        Ok(out)
    })
    .await
    .map_err(err)?
}

/// Coordinates typed in any supported format (decimal, DMS, ITM, UTM, plus codes) or None.
#[tauri::command]
pub async fn coords_parse(state: State<'_, Arc<AppState>>, text: String) -> R<Option<crate::coords::ParsedCoord>> {
    Ok(parse_coords(state.inner(), &text, None))
}

/// Offline Wikipedia summary of a `wikipedia` tag ("he:Title") or Wikidata id, from the Israel
/// address index (built with summaries since builder revision 4); None when not available.
#[tauri::command]
pub async fn wiki_summary(state: State<'_, Arc<AppState>>, tag: String) -> R<Option<WikiSummary>> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || match st.with_geocoder(|g| g.wiki(&tag)) {
        Ok(v) => Ok(v),
        Err(e) if e.to_string() == "NO_GEOCODE_DATA" => Ok(None),
        Err(e) => Err(err(e)),
    })
    .await
    .map_err(err)?
}

#[tauri::command]
pub async fn geocode_reverse(state: State<'_, Arc<AppState>>, lon: f64, lat: f64) -> R<Option<GeoResult>> {
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let b = crate::paths::BBOX_ISRAEL;
        let in_israel = lon >= b[0] && lon <= b[2] && lat >= b[1] && lat <= b[3];
        if in_israel {
            match st.with_geocoder(|g| g.reverse(lon, lat)) {
                Ok(Some(r)) => return Ok(Some(r)),
                Ok(None) => {}
                Err(e) if e.to_string() == "NO_GEOCODE_DATA" => {
                    // no local index: the nearest address from Photon (OSM) when online is allowed
                    if st.settings.read().routing_mode != "offline" {
                        if let Ok(Some(r)) = crate::online::photon::reverse(lon, lat) {
                            return Ok(Some(r));
                        }
                    }
                }
                Err(e) => return Err(err(e)),
            }
        }
        for (_, path, b) in st.region_geocoders() {
            if lon >= b[0] && lon <= b[2] && lat >= b[1] && lat <= b[3] {
                if let Ok(Some(r)) = st.with_region_geocoder(&path, |g| g.reverse(lon, lat)) {
                    return Ok(Some(r));
                }
            }
        }
        Ok(None)
    })
    .await
    .map_err(err)?
}

/// Points of interest of the given categories inside the viewport (map layer). The `category`
/// field carries the raw category id so the frontend can pick the marker icon. With `zoom`, only
/// the POIs the build-time thinning shows at that zoom (fewer, evenly spread, stable icons).
#[tauri::command]
pub async fn poi_layer(state: State<'_, Arc<AppState>>, cats: Vec<String>, bbox: [f64; 4], limit: Option<usize>, zoom: Option<f64>) -> R<Vec<GeoResult>> {
    let st = state.inner().clone();
    let limit = limit.unwrap_or(1500).clamp(1, 10000);
    tauri::async_runtime::spawn_blocking(move || {
        let c: Vec<&str> = cats.iter().map(String::as_str).collect();
        let overlaps = |b: &[f64; 4]| !(bbox[2] < b[0] || bbox[0] > b[2] || bbox[3] < b[1] || bbox[1] > b[3]);
        let mut out = Vec::new();
        if overlaps(&crate::paths::BBOX_ISRAEL) {
            match st.with_geocoder(|g| g.pois_in_bbox(&c, bbox, limit, zoom)) {
                Ok(v) => out = v,
                Err(e) if e.to_string() == "NO_GEOCODE_DATA" => {}
                Err(e) => return Err(err(e)),
            }
        }
        for (_, path, b) in st.region_geocoders() {
            if out.len() >= limit {
                break;
            }
            if overlaps(&b) {
                if let Ok(mut v) = st.with_region_geocoder(&path, |g| g.pois_in_bbox(&c, bbox, limit - out.len(), zoom)) {
                    out.append(&mut v);
                }
            }
        }
        // synagogues layer: also the Nedarim Plus synagogues the index lacks (from street zoom;
        // further out the index's own, thinned, are enough)
        if crate::geocode::categories::matches("place_of_worship:jewish", &c) && zoom.is_none_or(|z| z >= 14.0) && overlaps(&crate::paths::BBOX_ISRAEL) {
            let inside = |m: &&crate::data::minyanim::MosadPoint| m.lon >= bbox[0] && m.lon <= bbox[2] && m.lat >= bbox[1] && m.lat <= bbox[3];
            let list = extra_synagogues(&st);
            out.extend(list.iter().filter(inside).take(limit.saturating_sub(out.len())).map(|m| mosad_result(m, -16.0)));
        }
        Ok(out)
    })
    .await
    .map_err(err)?
}
