//! Mutable repository policy carried by manifests (SPEC §3.5). Integers only.

use serde::{Deserialize, Serialize};

use super::jcs;
use crate::error::{Error, Result};
use crate::ids::ContentId;

/// Default grace for repositories only ever reached through `rclone` (72 hours).
pub const DIRECT_GRACE_SECONDS: u64 = 259_200;
/// Default grace when mount clients write to the repository (14 days).
pub const MOUNT_GRACE_SECONDS: u64 = 1_209_600;
/// Smallest grace a mount push accepts without an explicit override (7 days).
pub const MOUNT_MINIMUM_GRACE_SECONDS: u64 = 604_800;
pub const GRACE_FLOOR_SECONDS: u64 = 3_600;
const DEFAULT_RETENTION_SECONDS: u64 = 2_592_000;
/// Wildcard allowing any installation to compact.
pub const ANY_COMPACTOR: &str = "*";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub compaction: CompactionPolicy,
    pub repack: RepackPolicy,
    pub gc: GcPolicy,
    pub retention: RetentionPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionPolicy {
    pub designated_compactors: Vec<String>,
    /// Zero disables compaction after a push.
    pub auto_compact_op_threshold: u64,
    pub lease_ttl_seconds: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepackPolicy {
    pub geometric_factor: u64,
    pub push_delta_window: u64,
    pub push_delta_depth: u64,
    pub compact_delta_window: u64,
    pub compact_delta_depth: u64,
    /// Budget shared by all `pack-objects` threads.
    pub window_memory_bytes: u64,
    pub max_pack_size: u64,
    pub max_chunk_pack_size: u64,
    pub dead_ratio_permille: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcPolicy {
    pub orphan_grace_seconds: u64,
    pub tombstone_grace_seconds: u64,
    pub manifest_grace_seconds: u64,
    pub op_grace_seconds: u64,
}

impl GcPolicy {
    pub fn uniform(seconds: u64) -> Self {
        GcPolicy {
            orphan_grace_seconds: seconds,
            tombstone_grace_seconds: seconds,
            manifest_grace_seconds: seconds,
            op_grace_seconds: seconds,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionPolicy {
    pub dead_data_seconds: u64,
}

impl Policy {
    pub fn new(designated_compactors: Vec<String>, grace_seconds: u64) -> Self {
        Policy {
            compaction: CompactionPolicy {
                designated_compactors,
                auto_compact_op_threshold: 16,
                lease_ttl_seconds: 900,
            },
            repack: RepackPolicy {
                geometric_factor: 2,
                push_delta_window: 10,
                push_delta_depth: 50,
                compact_delta_window: 50,
                compact_delta_depth: 50,
                window_memory_bytes: 268_435_456,
                max_pack_size: 536_870_912,
                max_chunk_pack_size: 268_435_456,
                dead_ratio_permille: 300,
            },
            gc: GcPolicy::uniform(grace_seconds),
            retention: RetentionPolicy {
                dead_data_seconds: DEFAULT_RETENTION_SECONDS,
            },
        }
    }

    pub fn allows_compactor(&self, client: &str) -> bool {
        self.compaction
            .designated_compactors
            .iter()
            .any(|c| c == ANY_COMPACTOR || c == client)
    }

    /// `JCS_BLAKE3(policy)`, the value a `policy_update` leases against.
    pub fn hash(&self) -> Result<ContentId> {
        let value = serde_json::to_value(self)
            .map_err(|e| Error::Integrity(format!("unserializable policy: {e}")))?;
        Ok(ContentId::of(jcs::canonicalize(&value)?.as_bytes()))
    }

    /// Checks ranges and the grace invariant. `unsafe_grace` lifts the one hour
    /// floor for tests.
    pub fn validate(&self, unsafe_grace: bool) -> Result<()> {
        self.validate_compaction()?;
        self.validate_repack()?;
        let gc = &self.gc;
        let orphan = gc.orphan_grace_seconds;
        if !unsafe_grace && orphan < GRACE_FLOOR_SECONDS {
            return invalid(format!(
                "orphan grace must be at least {GRACE_FLOOR_SECONDS}s"
            ));
        }
        let others = [
            ("tombstone", gc.tombstone_grace_seconds),
            ("manifest", gc.manifest_grace_seconds),
            ("op", gc.op_grace_seconds),
        ];
        for (name, seconds) in others {
            if seconds < orphan {
                return invalid(format!(
                    "{name} grace must not be shorter than orphan grace"
                ));
            }
        }
        Ok(())
    }

    fn validate_compaction(&self) -> Result<()> {
        let c = &self.compaction;
        if c.designated_compactors.is_empty()
            || c.designated_compactors.iter().any(String::is_empty)
        {
            return invalid("at least one designated compactor is required".into());
        }
        if c.lease_ttl_seconds < 30 {
            return invalid("lease TTL must be at least 30 seconds".into());
        }
        Ok(())
    }

    fn validate_repack(&self) -> Result<()> {
        let r = &self.repack;
        if r.geometric_factor < 2 {
            return invalid("geometric factor must be at least 2".into());
        }
        let deltas = [
            r.push_delta_window,
            r.push_delta_depth,
            r.compact_delta_window,
            r.compact_delta_depth,
        ];
        if deltas.iter().any(|d| *d > 4_095) {
            return invalid("delta window and depth must not exceed 4095".into());
        }
        if r.window_memory_bytes < 1 << 20 || r.dead_ratio_permille > 1_000 {
            return invalid("window memory or dead ratio is out of range".into());
        }
        if r.max_pack_size == 0 || r.max_chunk_pack_size == 0 {
            return invalid("maximum pack sizes must be positive".into());
        }
        Ok(())
    }
}

fn invalid(message: String) -> Result<()> {
    Err(Error::Usage(format!("invalid policy: {message}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy::new(vec!["a-1".into()], DIRECT_GRACE_SECONDS)
    }

    #[test]
    fn the_default_policy_matches_the_specification() {
        let policy = Policy::new(vec!["a".into()], MOUNT_GRACE_SECONDS);
        policy.validate(false).unwrap();
        let json = serde_json::to_value(&policy).unwrap();
        assert_eq!(json["compaction"]["auto_compact_op_threshold"], 16);
        assert_eq!(json["repack"]["window_memory_bytes"], 268_435_456);
        assert_eq!(json["gc"]["op_grace_seconds"], 1_209_600);
        assert_eq!(json["retention"]["dead_data_seconds"], 2_592_000);
    }

    #[test]
    fn the_hash_changes_with_any_field() {
        let mut other = policy();
        other.retention.dead_data_seconds += 1;
        assert_ne!(policy().hash().unwrap(), other.hash().unwrap());
        assert_eq!(policy().hash().unwrap(), policy().hash().unwrap());
    }

    #[test]
    fn grace_invariants_are_enforced() {
        let mut bad = policy();
        bad.gc.op_grace_seconds -= 1;
        assert_eq!(bad.validate(false).unwrap_err().exit_code(), 2);
        let mut short = policy();
        short.gc = GcPolicy::uniform(60);
        assert!(short.validate(false).is_err());
        short.validate(true).unwrap();
    }

    #[test]
    fn the_wildcard_admits_any_client() {
        assert!(policy().allows_compactor("a-1"));
        assert!(!policy().allows_compactor("b-2"));
        let any = Policy::new(vec![ANY_COMPACTOR.into()], DIRECT_GRACE_SECONDS);
        assert!(any.allows_compactor("b-2"));
    }
}
