use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const DEFAULT_RETENTION_DAYS: u32 = 7;
pub const INBOX_HIGH_WATER_PERCENT: u64 = 90;
pub const INBOX_LOW_WATER_PERCENT: u64 = 80;
pub const INBOX_INDEX_VERSION: u32 = 1;

/// One committed batch under the inbox. Only names recorded in the index may be removed automatically.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatchRecord {
    pub name: String,
    pub created_at_ms: u64,
    pub bytes: u64,
    pub file_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxIndex {
    pub version: u32,
    pub batches: Vec<BatchRecord>,
}

impl Default for InboxIndex {
    fn default() -> Self {
        Self {
            version: INBOX_INDEX_VERSION,
            batches: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupPlan {
    /// Oldest first. The caller applies these only when `fits` is true.
    pub remove: Vec<BatchRecord>,
    /// Projected inbox usage plus the pending incoming event after applying `remove`.
    pub bytes_after: u64,
    /// Whether the pending event fits after the planned removals.
    pub fits: bool,
}

/// Chooses committed batches to delete. Nothing is deleted implicitly by this function.
///
/// * the batch currently referenced by the clipboard must be in `protected`.
/// * batches older than `retention_days` are evicted first (0 disables age-based expiry).
/// * a hard quota overflow evicts oldest unprotected batches until the pending event fits.
/// * above the 90% high-water mark, oldest unprotected batches are evicted down to 80%
///   (never below `protected + pending`).
pub fn plan_cleanup(
    batches: &[BatchRecord],
    protected: &HashSet<String>,
    now_ms: u64,
    quota_bytes: u64,
    pending_bytes: u64,
    retention_days: u32,
) -> CleanupPlan {
    let mut remove: Vec<BatchRecord> = Vec::new();
    let mut remaining: Vec<&BatchRecord> = batches
        .iter()
        .filter(|b| !protected.contains(&b.name))
        .collect();
    remaining.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then(a.name.cmp(&b.name))
    });
    let protected_bytes: u64 = batches
        .iter()
        .filter(|b| protected.contains(&b.name))
        .map(|b| b.bytes)
        .sum();
    let mut used: u64 = batches.iter().map(|b| b.bytes).sum();

    if retention_days > 0 {
        let window = retention_days as u64 * 24 * 60 * 60 * 1000;
        let cutoff = now_ms.saturating_sub(window);
        let mut kept = Vec::new();
        for batch in remaining {
            if batch.created_at_ms < cutoff {
                used = used.saturating_sub(batch.bytes);
                remove.push(batch.clone());
            } else {
                kept.push(batch);
            }
        }
        remaining = kept;
    }

    let mut projected = used.saturating_add(pending_bytes);
    // Hard quota: this is also what makes the incoming event acceptable or not.
    let mut cursor = 0usize;
    while projected > quota_bytes && cursor < remaining.len() {
        let batch = remaining[cursor];
        projected = projected.saturating_sub(batch.bytes);
        used = used.saturating_sub(batch.bytes);
        remove.push(batch.clone());
        cursor += 1;
    }
    let fits = projected <= quota_bytes;

    if fits {
        let high = quota_bytes.saturating_mul(INBOX_HIGH_WATER_PERCENT) / 100;
        let low = quota_bytes.saturating_mul(INBOX_LOW_WATER_PERCENT) / 100;
        if projected > high {
            // If the protected clipboard + pending event already exceed the low mark, do not
            // throw away unrelated files in a futile attempt to reach it.
            let floor = low.max(protected_bytes.saturating_add(pending_bytes));
            while projected > floor && cursor < remaining.len() {
                let batch = remaining[cursor];
                projected = projected.saturating_sub(batch.bytes);
                used = used.saturating_sub(batch.bytes);
                remove.push(batch.clone());
                cursor += 1;
            }
        }
    }
    let _ = used;
    remove.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then(a.name.cmp(&b.name))
    });
    CleanupPlan {
        remove,
        bytes_after: projected,
        fits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(name: &str, created_at_ms: u64, bytes: u64) -> BatchRecord {
        BatchRecord {
            name: name.into(),
            created_at_ms,
            bytes,
            file_count: 1,
        }
    }
    fn protected(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }
    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NOW: u64 = 100 * DAY;

    #[test]
    fn seven_day_retention_skips_protected_batches() {
        let batches = vec![
            batch("old", NOW - 8 * DAY, 10),
            batch("old-protected", NOW - 9 * DAY, 20),
            batch("new", NOW - DAY, 30),
        ];
        let plan = plan_cleanup(&batches, &protected(&["old-protected"]), NOW, 1000, 0, 7);
        assert_eq!(
            plan.remove
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["old"]
        );
        assert_eq!(plan.bytes_after, 50);
        assert!(plan.fits);
    }

    #[test]
    fn zero_retention_keeps_files_until_quota_or_high_water() {
        let batches = vec![batch("a", 1, 50), batch("b", 2, 40), batch("c", 3, 10)];
        let plan = plan_cleanup(&batches, &HashSet::new(), NOW, 100, 0, 0);
        assert_eq!(plan.bytes_after, 50);
        assert_eq!(
            plan.remove
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
    }

    #[test]
    fn quota_eviction_never_removes_clipboard_batch() {
        let batches = vec![batch("a", 1, 70), batch("b", 2, 30)];
        let plan = plan_cleanup(&batches, &protected(&["a"]), NOW, 100, 40, 0);
        assert!(!plan.fits);
        assert_eq!(
            plan.remove
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn hard_quota_fit_then_high_water_floor_respects_pending() {
        let batches = vec![batch("a", 1, 40), batch("b", 2, 30), batch("c", 3, 20)];
        let plan = plan_cleanup(&batches, &HashSet::new(), NOW, 100, 15, 0);
        // used (90) + pending (15) = 105 > quota. Evict a → 50 used + 15 pending = 65.
        // That is below the 90% high-water mark, so no further eviction is needed.
        assert!(plan.fits);
        assert_eq!(
            plan.remove
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        assert_eq!(plan.bytes_after, 65);
    }

    #[test]
    fn high_water_evicts_down_to_eighty_percent_when_quota_still_fits() {
        let batches = vec![batch("a", 1, 40), batch("b", 2, 30), batch("c", 3, 15)];
        let plan = plan_cleanup(&batches, &HashSet::new(), NOW, 100, 10, 0);
        // 85 + 10 = 95 fits the hard quota but exceeds 90. Evict oldest 40 → 45 + 10 = 55 <= 80.
        assert!(plan.fits);
        assert_eq!(
            plan.remove
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        assert_eq!(plan.bytes_after, 55);
    }

    #[test]
    fn a_large_pending_event_does_not_delete_below_its_own_size() {
        let batches = vec![batch("a", 1, 49), batch("b", 2, 49)];
        let plan = plan_cleanup(&batches, &HashSet::new(), NOW, 100, 10, 0);
        // 98 + 10 > 100: evict a (58 remaining) fits the hard quota. That is enough;
        // the high-water floor is max(80, 10) = 80, which is already satisfied.
        assert!(plan.fits);
        assert_eq!(plan.remove.len(), 1);
        assert_eq!(plan.bytes_after, 59);
    }
}
