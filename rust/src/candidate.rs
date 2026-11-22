//! Candidate-content identity. A result is reviewed and delivered from exactly
//! the snapshot frozen at submission: body, tables, standard responses,
//! unresolved items, adopted findings/claims, evidence digests and artifact
//! versions. Lifecycle fields (review state, review ids, timestamps) and the
//! digest fields themselves are never part of the calculation.

use serde_json::Value;

/// Full candidate snapshot: body plus every basis a reviewer reads.
pub const SCHEMA: &str = "af.candidate.v2";
/// Historical rows only froze the content body; the digest is kept separate so
/// a migration never pretends the old review saw the full basis.
pub const LEGACY_SCHEMA: &str = "af.candidate.v1-content";

pub fn digest(value: &Value) -> String {
    crate::scenario::digest_text(&serde_json::to_string(value).unwrap_or_default())
}

/// Digest used by historical `frozen.contentDigest` rows.
pub fn legacy_content_digest(content: &Value) -> String {
    crate::scenario::digest_text(&content.to_string())
}

/// Recompute the digest of a frozen candidate snapshot. The snapshot already
/// excludes mutable lifecycle fields, so this is stable across reviews.
pub fn candidate_digest(snapshot: &Value) -> String {
    digest(snapshot)
}
