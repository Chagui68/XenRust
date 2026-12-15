//! Finds a function of one executable in another that links the same library (the XDK NUI
//! library in two titles, ADR-039): instructions are compared with what moves between builds
//! masked out, as sets of hashed 3-instruction runs.

use std::collections::HashSet;

use xenrust_xex::XexImage;

use crate::analysis::{BinaryAnalysis, read_guest_u32};

/// `raw` without what changes when the same code is linked elsewhere: branch displacements and
/// the 16-bit immediates of `addi`/`addis`/`ori`/`oris` and D-form loads and stores (addresses
/// of globals and string constants).
pub fn mask(raw: u32) -> u32 {
    match raw >> 26 {
        18 => raw & 0xFC00_0003,
        16 | 14 | 15 | 24 | 25 | 32..=55 => raw & 0xFFFF_0000,
        _ => raw,
    }
}

/// FNV-1a of a run. `nui_signatures` stores these values, so the hash must never change.
fn hash_run(run: &[u32]) -> u32 {
    run.iter()
        .flat_map(|w| w.to_be_bytes())
        .fold(0x811C_9DC5, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        })
}

/// The function's runs of three masked instructions, hashed.
pub fn shingles(xex: &XexImage, start: u32, end: u32) -> HashSet<u32> {
    let words: Vec<u32> = (start..end)
        .step_by(4)
        .filter_map(|pc| read_guest_u32(xex, pc).map(mask))
        .collect();
    words.windows(3).map(hash_run).collect()
}

/// Jaccard similarity of two functions' shingles, 0..=1.
pub fn similarity(a: &HashSet<u32>, b: &HashSet<u32>) -> f32 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f32 / union as f32
}

/// The `top` functions of `analysis` most like `reference`, best first, as (start, similarity).
pub fn best_matches(
    xex: &XexImage,
    analysis: &BinaryAnalysis,
    reference: &HashSet<u32>,
    top: usize,
) -> Vec<(u32, f32)> {
    let mut scored: Vec<(u32, f32)> = analysis
        .functions
        .values()
        .filter(|f| !f.is_import_thunk)
        .map(|f| {
            (
                f.start,
                similarity(reference, &shingles(xex, f.start, f.end)),
            )
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(top);
    scored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relinked_code_masks_to_the_same_words() {
        // bl +0x100 and bl -0x2000; lis r11,0x8200 and lis r11,0x8300; lwz r3,0x10(r11) twice.
        assert_eq!(mask(0x4800_0101), mask(0x4BFF_E001));
        assert_eq!(mask(0x3D60_8200), mask(0x3D60_8300));
        assert_eq!(mask(0x806B_0010), mask(0x806B_0234));
        // A different register or a different operation stays different.
        assert_ne!(mask(0x806B_0010), mask(0x808B_0010));
        assert_ne!(mask(0x7C63_2214), mask(0x7C63_2050));
    }

    #[test]
    fn the_run_hash_still_matches_the_stored_signatures() {
        assert_eq!(
            hash_run(&[0x3D60_0000, 0x806B_0000, 0x4800_0001]),
            0x5B55_7546
        );
    }

    #[test]
    fn similarity_is_the_shared_fraction_of_runs() {
        let a: HashSet<u32> = [1, 2].into();
        let b: HashSet<u32> = [1, 9].into();
        assert_eq!(similarity(&a, &a), 1.0);
        assert!((similarity(&a, &b) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(similarity(&HashSet::new(), &HashSet::new()), 0.0);
    }
}
