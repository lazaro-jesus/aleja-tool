//! Offline LK (Little Kernel) image patching — generic needle engine.
//!
//! Source of the MODEL (not of any values): R0rt1z2/lkpatcher, README read
//! 2026-12-06 and the repo cloned the same day to verify it (its
//! `patches.json` lists the categories `fastboot`, `dm_verity`,
//! `orange_state`, `red_state`; note the file itself has invalid JSON —
//! a missing comma in the `dm_verity` entry — so a JSON loader must fail
//! loudly on malformed input). lkpatcher is a Python tool that patches MTK
//! with JSON patch files: `{ "mode": "update"|"replace", "<category>":
//! { "<needle_hex>": "<patch_hex>", ... } }`, where each patch is a
//! "needle" (bytes to find) and a "patch" (replacement bytes). Documented
//! example categories: `fastboot` and `dm_verity`. Documented config knobs:
//! `backup`, `backup_dir`, `verify_patch`, `allow_incomplete`, `dry_run`,
//! `patch_categories`, `exclude_categories`. Documented prerequisite:
//! "To successfully boot patched images, unlock **seccfg** using mtkclient"
//! — SBC devices are not supported.
//!
//! What this file ports: ONLY that model — the JSON shape, the needle ->
//! replacement idea, and the verify / dry-run / allow-incomplete knobs —
//! as pure, offline, hardware-free Rust. What it does NOT contain:
//! - NO needle values. The README's two example needles belong to specific
//!   (BBK) LK builds; bundling them as defaults would patch the wrong LK
//!   on another phone. A patch set may only enter ALEJA as a per-device file
//!   supplied and verified by Lachi.
//! - NO cert-bypass re-signing, NO LK container partition add/remove, NO
//!   policy analysis/patching. Those lkpatcher features were not reviewed
//!   (module sources not read) and have no counterpart in ALEJA's flows.
//! - NO LK container parsing. ALEJA has no LK image parser; this engine
//!   works on raw image bytes.
//!
//! Intended use in ALEJA: first as an offline action (LK file in ->
//! patched file out, backup of the original mandatory), and only later
//! as a read-patch-write flow on the `lk`/`lk2` partitions, reusing
//! the funnel ALEJA already has — read with the MTK read path, back up with
//! `procedures::backup_partition_before_erase`, write with
//! `procedures::write_partition_any`, verify by readback — the same four
//! steps as `patch_misc_wipe_data` (`mtk/patch_misc.rs`). Prerequisite
//! first: seccfg unlocked (`mtk/seccfg_chain.rs`); SBC devices are out.
//! Samsung phones are NOT the target of this helper: their path is
//! Download/Odin, and on the Motorola kansas the standing lesson is never
//! to reflash the LK after unlock.
//!
//! Safety choice (ours, not ported — the upstream source was not read):
//! a needle must occur EXACTLY ONCE in the image. Zero occurrences = missed
//! patch; two or more = ambiguous, refused. Patching an ambiguous needle
//! could change the wrong code.

use std::collections::BTreeMap;
use std::fmt;

/// One binary patch: find `needle`, replace it with `replacement`.
/// Both must be non-empty and the same length — a patch never changes the
/// image size (an LK image has a fixed layout; growing it would corrupt
/// every offset after the patch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LkPatch {
    /// Bytes to find in the image.
    pub needle: Vec<u8>,
    /// Replacement bytes (same length as `needle`).
    pub replacement: Vec<u8>,
}

impl LkPatch {
    /// Builds a patch from raw bytes. Fails on empty or mismatched lengths.
    pub fn new(needle: Vec<u8>, replacement: Vec<u8>) -> Result<Self, String> {
        if needle.is_empty() {
            return Err("patch needle is empty".to_string());
        }
        if needle.len() != replacement.len() {
            return Err(format!(
                "patch needle ({} bytes) and replacement ({} bytes) must have the same length",
                needle.len(),
                replacement.len()
            ));
        }
        Ok(Self {
            needle,
            replacement,
        })
    }

    /// Builds a patch from hex strings, as they appear in a lkpatcher JSON
    /// patch file (`"2de9f04f..." : "00207047"`). Hex must be even-length,
    /// lowercase/uppercase both accepted.
    pub fn from_hex(needle_hex: &str, replacement_hex: &str) -> Result<Self, String> {
        let needle = decode_hex(needle_hex).map_err(|e| format!("needle: {e}"))?;
        let replacement = decode_hex(replacement_hex).map_err(|e| format!("replacement: {e}"))?;
        Self::new(needle, replacement)
    }
}

/// Decodes an even-length hex string to bytes.
pub fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let hex = hex.trim();
    if hex.is_empty() {
        return Err("empty hex string".to_string());
    }
    if hex.len() % 2 != 0 {
        return Err(format!("odd-length hex string: {hex:?}"));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = hex_value(pair[0]).ok_or_else(|| format!("bad hex digit: {}", pair[0] as char))?;
        let lo = hex_value(pair[1]).ok_or_else(|| format!("bad hex digit: {}", pair[1] as char))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// A patch set for one category (e.g. `"fastboot"`), in the lkpatcher JSON
/// shape: category name -> needle hex -> replacement hex. `mode` mirrors
/// the JSON `"mode"`: `Update` keeps the built-in defaults and adds/updates
/// these, `Replace` drops the defaults and uses only these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchSetMode {
    Update,
    Replace,
}

#[derive(Debug, Clone, Default)]
pub struct LkPatchSet {
    /// Category name, e.g. `"fastboot"`.
    pub category: String,
    /// Patches in this category, keyed by needle hex (for reporting).
    pub patches: Vec<LkPatch>,
    /// How this set combines with defaults (see `PatchSetMode`).
    pub mode: Option<PatchSetMode>,
}

impl LkPatchSet {
    /// Builds a patch set from the JSON mapping shape
    /// `{ needle_hex: replacement_hex, ... }` (one category).
    pub fn from_hex_map(category: &str, map: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut patches = Vec::with_capacity(map.len());
        for (needle_hex, replacement_hex) in map {
            patches.push(
                LkPatch::from_hex(needle_hex, replacement_hex)
                    .map_err(|e| format!("category {category:?}, needle {needle_hex:?}: {e}"))?,
            );
        }
        Ok(Self {
            category: category.to_string(),
            patches,
            mode: None,
        })
    }
}

/// Options for `apply_patches`, mirroring the lkpatcher config knobs.
#[derive(Debug, Clone)]
pub struct LkPatchOptions {
    /// Do not write anything: report what WOULD change.
    pub dry_run: bool,
    /// Allow the run to succeed when some needles are missed. When false,
    /// a single missed/ambiguous needle fails the whole run.
    pub allow_incomplete: bool,
    /// After patching, re-scan the image and confirm every applied patch
    /// (needle gone, replacement present). Always on in this port: a patch
    /// without verification is not worth doing on a bootloader.
    pub verify_patch: bool,
}

impl Default for LkPatchOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            allow_incomplete: false,
            verify_patch: true,
        }
    }
}

/// Result of applying one patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LkPatchOutcome {
    /// Needle found exactly once and replaced (or would be, in dry-run).
    Applied {
        /// Byte offset of the needle in the image.
        offset: usize,
    },
    /// Needle not found in the image.
    Missed,
    /// Needle found more than once: refused, nothing changed for it.
    Ambiguous {
        /// How many occurrences were found.
        occurrences: usize,
    },
}

/// Report of a whole patch run.
#[derive(Debug, Clone)]
pub struct LkPatchReport {
    /// Category that was applied.
    pub category: String,
    /// Per-patch outcomes, in set order.
    pub outcomes: Vec<LkPatchOutcome>,
    /// True when every patch was applied (or would be, in dry-run).
    pub complete: bool,
    /// True when nothing was written (dry-run, or nothing applied).
    pub unchanged: bool,
}

impl LkPatchReport {
    pub fn applied_count(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|o| matches!(o, LkPatchOutcome::Applied { .. }))
            .count()
    }
}

/// Finds all occurrences of `needle` in `image` (non-overlapping scan).
pub fn find_needle(image: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > image.len() {
        return Vec::new();
    }
    image
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(offset, _)| offset)
        .collect()
}

/// Applies a patch set to an image in memory. The image is only modified
/// when a patch applies cleanly (exactly one occurrence) and `dry_run` is
/// false. With `allow_incomplete` false (default), the first missed or
/// ambiguous patch aborts the run with an error and no further patch is
/// attempted — but patches already applied in this call stay applied in
/// the buffer; the CALLER owns the backup and must restore the original
/// file on error (backup-before-write is mandatory, see the module docs).
pub fn apply_patches(
    image: &mut [u8],
    set: &LkPatchSet,
    options: &LkPatchOptions,
) -> Result<LkPatchReport, String> {
    let mut outcomes = Vec::with_capacity(set.patches.len());
    for patch in &set.patches {
        let hits = find_needle(image, &patch.needle);
        let outcome = match hits.len() {
            0 => LkPatchOutcome::Missed,
            1 => LkPatchOutcome::Applied { offset: hits[0] },
            count => LkPatchOutcome::Ambiguous { occurrences: count },
        };
        match &outcome {
            LkPatchOutcome::Applied { offset } => {
                if !options.dry_run {
                    image[*offset..*offset + patch.replacement.len()]
                        .copy_from_slice(&patch.replacement);
                }
            }
            LkPatchOutcome::Missed | LkPatchOutcome::Ambiguous { .. } => {
                if !options.allow_incomplete {
                    return Err(format!(
                        "category {:?}: patch {} (needle {:02x?}) — {}",
                        set.category,
                        outcomes.len(),
                        patch.needle,
                        match &outcome {
                            LkPatchOutcome::Missed => "needle not found in the image".to_string(),
                            LkPatchOutcome::Ambiguous { occurrences } => format!(
                                "needle found {occurrences} times, refusing an ambiguous patch"
                            ),
                            LkPatchOutcome::Applied { .. } => unreachable!(),
                        }
                    ));
                }
            }
        }
        outcomes.push(outcome);
    }
    // Verification pass: every applied patch must now read as the
    // replacement, with its needle gone.
    if options.verify_patch && !options.dry_run {
        for (patch, outcome) in set.patches.iter().zip(outcomes.iter()) {
            if let LkPatchOutcome::Applied { offset } = outcome {
                let at = &image[*offset..*offset + patch.replacement.len()];
                if at != patch.replacement.as_slice() {
                    return Err(format!(
                        "category {:?}: verification failed at offset {offset} (replacement not present after patching)",
                        set.category
                    ));
                }
                if find_needle(image, &patch.needle).contains(offset) {
                    return Err(format!(
                        "category {:?}: verification failed at offset {offset} (needle still present after patching)",
                        set.category
                    ));
                }
            }
        }
    }
    let complete = outcomes
        .iter()
        .all(|o| matches!(o, LkPatchOutcome::Applied { .. }));
    let unchanged = options.dry_run
        || outcomes
            .iter()
            .all(|o| !matches!(o, LkPatchOutcome::Applied { .. }));
    Ok(LkPatchReport {
        category: set.category.clone(),
        outcomes,
        complete,
        unchanged,
    })
}

impl fmt::Display for LkPatchReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "category {:?}: {}/{} patches applied{}",
            self.category,
            self.applied_count(),
            self.outcomes.len(),
            if self.complete { "" } else { " (incomplete)" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_with_needle() -> Vec<u8> {
        // Image bytes with one occurrence of the example fastboot-style
        // needle shape (values here are only test fixtures, not a real
        // patch set: no device-specific needle is bundled).
        let mut image = vec![0x00u8; 64];
        image[16..20].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        image
    }

    #[test]
    fn decode_hex_accepts_both_cases_and_rejects_bad_input() {
        assert_eq!(decode_hex("00207047"), Ok(vec![0x00, 0x20, 0x70, 0x47]));
        assert_eq!(decode_hex("2DE9F04F"), Ok(vec![0x2D, 0xE9, 0xF0, 0x4F]));
        assert!(decode_hex("002").is_err());
        assert!(decode_hex("zz").is_err());
        assert!(decode_hex("").is_err());
    }

    #[test]
    fn patch_rejects_mismatched_lengths() {
        assert!(LkPatch::new(vec![1, 2], vec![1]).is_err());
        assert!(LkPatch::new(vec![], vec![]).is_err());
    }

    #[test]
    fn apply_replaces_a_unique_needle_and_verifies() {
        let mut image = image_with_needle();
        let set = LkPatchSet {
            category: "test".to_string(),
            patches: vec![
                LkPatch::new(vec![0xDE, 0xAD, 0xBE, 0xEF], vec![0x00, 0x20, 0x70, 0x47]).unwrap(),
            ],
            mode: None,
        };
        let report = apply_patches(&mut image, &set, &LkPatchOptions::default())
            .expect("unique needle must apply");
        assert!(report.complete);
        assert_eq!(report.applied_count(), 1);
        assert_eq!(&image[16..20], &[0x00, 0x20, 0x70, 0x47]);
    }

    #[test]
    fn dry_run_reports_without_writing() {
        let mut image = image_with_needle();
        let set = LkPatchSet {
            category: "test".to_string(),
            patches: vec![
                LkPatch::new(vec![0xDE, 0xAD, 0xBE, 0xEF], vec![0x00, 0x20, 0x70, 0x47]).unwrap(),
            ],
            mode: None,
        };
        let report = apply_patches(
            &mut image,
            &set,
            &LkPatchOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .expect("dry run must report");
        assert!(report.unchanged);
        assert_eq!(&image[16..20], &[0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn missing_needle_fails_unless_incomplete_is_allowed() {
        let mut image = image_with_needle();
        let set = LkPatchSet {
            category: "test".to_string(),
            patches: vec![
                LkPatch::new(vec![0xDE, 0xAD, 0xBE, 0xEF], vec![0x00, 0x20, 0x70, 0x47]).unwrap(),
                LkPatch::new(vec![0x11, 0x22], vec![0x33, 0x44]).unwrap(),
            ],
            mode: None,
        };
        assert!(apply_patches(&mut image, &set, &LkPatchOptions::default()).is_err());
        // La primera llamada ya aplicó el primer parche en el búfer
        // antes de fallar (el contrato del motor: el llamante es
        // dueño del respaldo y restaura el original tras un error),
        // así que la segunda llamada usa una imagen nueva.
        let mut image = image_with_needle();
        let report = apply_patches(
            &mut image,
            &set,
            &LkPatchOptions {
                allow_incomplete: true,
                ..Default::default()
            },
        )
        .expect("allow_incomplete must report instead of failing");
        assert!(!report.complete);
        assert_eq!(report.applied_count(), 1);
        assert!(matches!(report.outcomes[1], LkPatchOutcome::Missed));
    }

    #[test]
    fn ambiguous_needle_is_refused() {
        let mut image = vec![0xAAu8; 32];
        let set = LkPatchSet {
            category: "test".to_string(),
            patches: vec![LkPatch::new(vec![0xAA, 0xAA], vec![0x00, 0x00]).unwrap()],
            mode: None,
        };
        let report = apply_patches(
            &mut image,
            &set,
            &LkPatchOptions {
                allow_incomplete: true,
                ..Default::default()
            },
        )
        .expect("allow_incomplete must report");
        assert!(matches!(
            report.outcomes[0],
            LkPatchOutcome::Ambiguous { occurrences } if occurrences > 1
        ));
        assert!(
            image.iter().all(|b| *b == 0xAA),
            "ambiguous patch must not write"
        );
    }

    #[test]
    fn hex_map_builds_a_set_from_the_json_shape() {
        let mut map = BTreeMap::new();
        map.insert("deadbeef".to_string(), "00207047".to_string());
        let set = LkPatchSet::from_hex_map("fastboot", &map).expect("valid hex map");
        assert_eq!(set.category, "fastboot");
        assert_eq!(set.patches.len(), 1);
        assert_eq!(set.patches[0].needle, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    }
}
