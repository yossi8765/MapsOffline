//! Delta updates of the ready-made data. The weekly build (tools/ci-data.sh) publishes, next to
//! each component's full `.mapsdata`, binary patches from the previous weeks' builds: a zstd
//! frame compressed with the previous build's file as reference prefix ("patch-from"), so it holds
//! only what changed. `deltas.json` lists them; the app follows a chain of patches from the
//! version it has installed to the published one and downloads only those
//! (`prebuilt::install_one`). Every step checks the size and SHA-256 of the file it starts from and
//! of the file it makes; anything unexpected falls back to the full download.
//!
//! A delta file: `MODELTA1`, u32 LE header length, JSON [`DeltaInfo`], then one zstd frame.
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::manifest::Manifest;
use crate::paths::{atomic_replace, DataPaths};
use crate::types::DataComponent;

const MAGIC: &[u8; 8] = b"MODELTA1";
/// 256 MB window: enough to reach any byte of the reference for every component but satellite
/// imagery (whose patch then finds fewer matches, still correct). The decoder never needs more
/// than the target's size.
const MAX_WINDOW_LOG: u32 = 28;
const MAX_HEADER: u32 = 1 << 20;
/// A step's output may not exceed this (the free-space check and memory trust the header).
const MAX_TARGET: u64 = 4 << 30;
/// Longest chain of weekly patches the app follows.
pub const MAX_CHAIN: usize = 8;
pub const INDEX_FILE: &str = "deltas.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaInfo {
    pub component: DataComponent,
    pub base_version: String,
    pub base_sha256: String,
    pub base_size: u64,
    pub target_version: String,
    pub target_sha256: String,
    pub target_size: u64,
    /// The new download sidecar (`israel.pmtiles.meta.json`) of the map components.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar: Option<String>,
}

/// One patch of a release (`deltas.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub file: String,
    pub size: u64,
    /// Build date of the release that first published it (pruning).
    pub created: String,
    #[serde(flatten)]
    pub info: DeltaInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    pub deltas: Vec<IndexEntry>,
}

fn hex(d: impl AsRef<[u8]>) -> String {
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes))
}

fn window_log(base: u64, target: u64) -> u32 {
    let n = (base + target).max(2);
    (64 - (n - 1).leading_zeros()).clamp(20, MAX_WINDOW_LOG)
}

/// The patches that lead from `from` to `to` for `c`, in order (None when there is no chain).
pub fn chain<'a>(index: &'a [IndexEntry], c: DataComponent, from: &str, to: &str) -> Option<Vec<&'a IndexEntry>> {
    let mut out = Vec::new();
    let mut cur = from.to_string();
    while cur != to {
        if out.len() >= MAX_CHAIN {
            return None;
        }
        // several patches may start here (published by different weeks): take the one that
        // goes furthest, i.e. straight to the target when there is one
        let next = index
            .iter()
            .filter(|e| e.info.component == c && e.info.base_version == cur)
            .max_by_key(|e| (e.info.target_version == to, e.created.clone()))?;
        out.push(next);
        cur = next.info.target_version.clone();
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// writing (the weekly build)

/// Write a patch turning `base` into the bytes `target` yields (`info` describes both).
pub fn write_delta(info: &DeltaInfo, base: &[u8], target: &mut dyn Read, out: &Path, level: i32) -> anyhow::Result<u64> {
    let tmp = out.with_extension("delta.tmp");
    let r = (|| -> anyhow::Result<()> {
        let mut w = BufWriter::new(File::create(&tmp)?);
        let header = serde_json::to_vec(info)?;
        w.write_all(MAGIC)?;
        w.write_all(&(header.len() as u32).to_le_bytes())?;
        w.write_all(&header)?;
        let mut enc = zstd::stream::write::Encoder::with_ref_prefix(w, level, base)?;
        enc.window_log(window_log(info.base_size, info.target_size))?;
        enc.long_distance_matching(true)?;
        enc.include_checksum(true)?;
        enc.set_pledged_src_size(Some(info.target_size))?;
        let n = io::copy(target, &mut enc)?;
        if n != info.target_size {
            bail!("target is {n} bytes, expected {}", info.target_size);
        }
        enc.finish()?.flush()?;
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    atomic_replace(out, &tmp)?;
    Ok(std::fs::metadata(out)?.len())
}

fn entry_name(c: DataComponent) -> String {
    let s = super::components::spec(c);
    format!("{}/{}", s.dir, s.file)
}

fn package_version(zip: &mut ZipArchive<File>, c: DataComponent) -> anyhow::Result<String> {
    let mut s = String::new();
    zip.by_name("manifest.json").context("package without manifest.json")?.read_to_string(&mut s)?;
    let m: Manifest = serde_json::from_str(&s)?;
    m.entry(c).and_then(|e| e.version.clone()).ok_or_else(|| anyhow!("package manifest has no version of {c:?}"))
}

/// Patch from the component file of package `old` to the one of package `new`; None when both
/// hold the same version.
pub fn make_from_packages(old: &Path, new: &Path, c: DataComponent, out: &Path, level: i32) -> anyhow::Result<Option<DeltaInfo>> {
    let name = entry_name(c);
    let mut zo = ZipArchive::new(File::open(old).with_context(|| format!("open {}", old.display()))?)?;
    let mut zn = ZipArchive::new(File::open(new).with_context(|| format!("open {}", new.display()))?)?;
    let (vo, vn) = (package_version(&mut zo, c)?, package_version(&mut zn, c)?);
    if vo == vn {
        return Ok(None);
    }
    let mut base = Vec::new();
    zo.by_name(&name).with_context(|| format!("{} has no {name}", old.display()))?.read_to_end(&mut base)?;
    let (target_sha256, target_size) = {
        let mut e = zn.by_name(&name).with_context(|| format!("{} has no {name}", new.display()))?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut n = 0u64;
        loop {
            let k = e.read(&mut buf)?;
            if k == 0 {
                break;
            }
            h.update(&buf[..k]);
            n += k as u64;
        }
        (hex(h.finalize()), n)
    };
    let sidecar_name = super::download::meta_path(Path::new(&name)).to_string_lossy().replace('\\', "/");
    let sidecar = match zn.by_name(&sidecar_name) {
        Ok(mut e) => {
            let mut s = String::new();
            e.read_to_string(&mut s)?;
            Some(s)
        }
        Err(_) => None,
    };
    let info = DeltaInfo {
        component: c,
        base_version: vo,
        base_sha256: sha256(&base),
        base_size: base.len() as u64,
        target_version: vn,
        target_sha256,
        target_size,
        sidecar,
    };
    let mut e = zn.by_name(&name)?;
    write_delta(&info, &base, &mut e, out, level)?;
    Ok(Some(info))
}

/// The weekly build's step: patches from the previous release (`prev`: its component packages,
/// `deltas.json` and patch files) to the new packages in `out`, plus the previous patches that
/// still lead to the new versions (at most `keep` per component). Writes `out/deltas.json`.
/// A patch larger than `max_ratio` of the full package is not worth publishing.
pub fn publish(prev: &Path, out: &Path, today: &str, keep: usize, max_ratio: f64, log_line: &dyn Fn(&str)) -> anyhow::Result<Index> {
    let old_index: Index = std::fs::read(prev.join(INDEX_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut index = Index { format: 1, deltas: Vec::new() };
    for c in super::prebuilt::PUBLISHED {
        let key = super::components::spec(c).key;
        let (old_pkg, new_pkg) = (prev.join(format!("{key}.mapsdata")), out.join(format!("{key}.mapsdata")));
        if !new_pkg.exists() {
            continue;
        }
        let new_version = {
            let mut z = ZipArchive::new(File::open(&new_pkg)?)?;
            package_version(&mut z, c)?
        };
        let mut mine: Vec<IndexEntry> = Vec::new();
        if old_pkg.exists() {
            let full = std::fs::metadata(&new_pkg)?.len();
            // name by the base's checksum: unique, and the same base never gets two names
            let tmp_out = out.join(format!("{key}.new.delta"));
            let t = std::time::Instant::now();
            let level = if full > 64 << 20 { 15 } else { 19 };
            match make_from_packages(&old_pkg, &new_pkg, c, &tmp_out, level) {
                Ok(Some(info)) => {
                    let size = std::fs::metadata(&tmp_out)?.len();
                    let file = format!("{key}.{}.delta", &info.base_sha256[..12]);
                    if (size as f64) <= full as f64 * max_ratio {
                        std::fs::rename(&tmp_out, out.join(&file))?;
                        log_line(&format!("{key}: delta {} -> {} = {:.1} MB of {:.1} MB ({:.0} s)", info.base_version, info.target_version, size as f64 / 1e6, full as f64 / 1e6, t.elapsed().as_secs_f64()));
                        mine.push(IndexEntry { file, size, created: today.to_string(), info });
                    } else {
                        let _ = std::fs::remove_file(&tmp_out);
                        log_line(&format!("{key}: delta {:.1} MB of {:.1} MB is not worth it", size as f64 / 1e6, full as f64 / 1e6));
                    }
                }
                Ok(None) => log_line(&format!("{key}: unchanged")),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp_out);
                    log_line(&format!("{key}: no delta ({e:#})"));
                }
            }
        }
        // older patches whose chain ends at the new version
        let mut reach: Vec<String> = vec![new_version.clone()];
        reach.extend(mine.iter().map(|e| e.info.base_version.clone()));
        let mut olds: Vec<&IndexEntry> = old_index.deltas.iter().filter(|e| e.info.component == c && prev.join(&e.file).exists()).collect();
        olds.sort_by(|a, b| b.created.cmp(&a.created));
        let mut changed = true;
        while changed && mine.len() < keep {
            changed = false;
            for e in &olds {
                if mine.len() >= keep {
                    break;
                }
                if reach.contains(&e.info.target_version) && !mine.iter().any(|m| m.file == e.file) {
                    std::fs::copy(prev.join(&e.file), out.join(&e.file))?;
                    reach.push(e.info.base_version.clone());
                    mine.push((*e).clone());
                    changed = true;
                }
            }
        }
        index.deltas.extend(mine);
    }
    std::fs::write(out.join(INDEX_FILE), serde_json::to_vec_pretty(&index)?)?;
    Ok(index)
}

// ---------------------------------------------------------------------------------------------
// applying (the app)

fn read_header(r: &mut impl Read) -> anyhow::Result<DeltaInfo> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).context("delta file too short")?;
    if &magic != MAGIC {
        bail!("UPDATE_FILE_INVALID: not a MapsOffline delta file");
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > MAX_HEADER {
        bail!("UPDATE_FILE_INVALID: delta header too large");
    }
    let mut h = vec![0u8; len as usize];
    r.read_exact(&mut h)?;
    serde_json::from_slice(&h).context("delta header")
}

/// Apply one patch to `base` (checked against the header); returns the new bytes, checked too.
pub fn apply_one(base: &[u8], delta: &Path, progress: &mut dyn FnMut(u64, u64) -> bool) -> anyhow::Result<(Vec<u8>, DeltaInfo)> {
    let mut r = BufReader::with_capacity(1 << 20, File::open(delta).with_context(|| format!("open {}", delta.display()))?);
    let info = read_header(&mut r)?;
    if info.base_size != base.len() as u64 || sha256(base) != info.base_sha256 {
        bail!("the installed file is not the delta's base");
    }
    if info.target_size > MAX_TARGET {
        bail!("UPDATE_FILE_INVALID: delta target implausibly large");
    }
    let mut dec = zstd::stream::read::Decoder::with_ref_prefix(r, base)?;
    dec.window_log_max(31)?;
    let mut out = Vec::with_capacity(info.target_size as usize);
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = dec.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() as u64 > info.target_size {
            bail!("UPDATE_FILE_INVALID: delta yields more than it declares");
        }
        if !progress(out.len() as u64, info.target_size) {
            bail!("cancelled");
        }
    }
    if out.len() as u64 != info.target_size || sha256(&out) != info.target_sha256 {
        bail!("CHECKSUM_MISMATCH: the patched file is not the published one");
    }
    Ok((out, info))
}

/// Bring the installed file of `c` from its recorded version to `target` through the patch files
/// `deltas` (in chain order), then install it and record the version. Nothing is replaced unless
/// the whole chain succeeds.
pub fn apply_chain(paths: &DataPaths, c: DataComponent, deltas: &[PathBuf], target: &str, progress: &mut dyn FnMut(u64, u64) -> bool) -> anyhow::Result<()> {
    let dest = paths.component_file(c);
    let mut version = Manifest::load(paths).entry(c).and_then(|e| e.version.clone()).ok_or_else(|| anyhow!("no installed version"))?;
    let mut cur = std::fs::read(&dest).with_context(|| format!("read {}", dest.display()))?;
    let mut sidecar = None;
    let steps = deltas.len() as u64;
    for (i, d) in deltas.iter().enumerate() {
        let i = i as u64;
        let (next, info) = apply_one(&cur, d, &mut |done, total| progress(i * 1000 + done * 1000 / total.max(1), steps * 1000))?;
        if info.component != c || info.base_version != version {
            bail!("delta {} does not continue from {version}", d.display());
        }
        version = info.target_version;
        sidecar = info.sidecar.or(sidecar);
        cur = next;
    }
    if version != target {
        bail!("the delta chain ends at {version}, not {target}");
    }
    super::disk::ensure_free(&paths.root, cur.len() as u64)?;
    let tmp = dest.with_extension("delta.tmp");
    std::fs::write(&tmp, &cur)?;
    drop(cur);
    if c == DataComponent::Geocode && dest == paths.geocode_file() {
        crate::geocode::replace_index(&dest, &tmp)?;
    } else {
        atomic_replace(&dest, &tmp)?;
    }
    if let Some(s) = sidecar {
        let meta = super::download::meta_path(&dest);
        let t = meta.with_extension("json.tmp");
        std::fs::write(&t, s)?;
        atomic_replace(&meta, &t)?;
    }
    Manifest::record(paths, c, Some(version))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(c: DataComponent, base: &[u8], target: &[u8], bv: &str, tv: &str) -> DeltaInfo {
        DeltaInfo {
            component: c,
            base_version: bv.into(),
            base_sha256: sha256(base),
            base_size: base.len() as u64,
            target_version: tv.into(),
            target_sha256: sha256(target),
            target_size: target.len() as u64,
            sidecar: None,
        }
    }

    fn sample(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn patch_roundtrip_and_chain() {
        let dir = std::env::temp_dir().join(format!("mo-delta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = DataPaths::new(&dir);
        paths.ensure_dirs().unwrap();
        let c = DataComponent::Transit;
        // v1 random; v2 = v1 with an insertion and a changed block; v3 = v2 with a block cut
        let v1 = sample(7, 3 << 20);
        let mut v2 = v1.clone();
        v2.splice(1000..1000, b"inserted bytes".iter().copied());
        v2[2_000_000..2_000_100].fill(9);
        let mut v3 = v2.clone();
        v3.drain(500_000..600_000);
        let (d1, d2) = (dir.join("a.delta"), dir.join("b.delta"));
        let n1 = write_delta(&info(c, &v1, &v2, "v1", "v2"), &v1, &mut &v2[..], &d1, 19).unwrap();
        write_delta(&info(c, &v2, &v3, "v2", "v3"), &v2, &mut &v3[..], &d2, 19).unwrap();
        assert!(n1 < 20_000, "a small change makes a small patch ({n1} bytes)");

        let (out, _) = apply_one(&v1, &d1, &mut |_, _| true).unwrap();
        assert_eq!(out, v2);
        assert!(apply_one(&v2, &d1, &mut |_, _| true).is_err(), "wrong base is refused");

        std::fs::write(paths.component_file(c), &v1).unwrap();
        Manifest::record(&paths, c, Some("v1".into())).unwrap();
        assert!(apply_chain(&paths, c, std::slice::from_ref(&d2), "v3", &mut |_, _| true).is_err(), "a chain must start at the installed version");
        assert_eq!(std::fs::read(paths.component_file(c)).unwrap(), v1, "nothing replaced on failure");
        apply_chain(&paths, c, &[d1, d2], "v3", &mut |_, _| true).unwrap();
        assert_eq!(std::fs::read(paths.component_file(c)).unwrap(), v3);
        assert_eq!(Manifest::load(&paths).entry(c).unwrap().version.as_deref(), Some("v3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_chains() {
        let c = DataComponent::Geocode;
        let e = |f: &str, b: &str, t: &str, d: &str| IndexEntry {
            file: f.into(),
            size: 1,
            created: d.into(),
            info: DeltaInfo { component: c, base_version: b.into(), base_sha256: String::new(), base_size: 0, target_version: t.into(), target_sha256: String::new(), target_size: 0, sidecar: None },
        };
        let idx = vec![e("1", "A", "B", "2026-12-06"), e("2", "B", "C", "2026-12-13"), e("3", "C", "D", "2026-12-20"), e("4", "B", "D", "2026-12-20")];
        let files = |v: Option<Vec<&IndexEntry>>| v.map(|v| v.iter().map(|e| e.file.clone()).collect::<Vec<_>>());
        assert_eq!(files(chain(&idx, c, "A", "D")), Some(vec!["1".to_string(), "4".to_string()]));
        assert_eq!(files(chain(&idx, c, "C", "D")), Some(vec!["3".to_string()]));
        assert_eq!(files(chain(&idx, c, "D", "D")), Some(vec![]));
        assert_eq!(chain(&idx, c, "X", "D"), None);
        assert_eq!(chain(&idx, DataComponent::Tiles, "A", "D"), None);
    }
}
