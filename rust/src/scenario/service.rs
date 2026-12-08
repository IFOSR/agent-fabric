//! Unified scenario configuration service.
//!
//! Every configuration entry point (settings forms, builder conversation,
//! imports) writes through this service. Business execution never reads the
//! current definition: it reads the revision bound to the task.

use crate::config::Config;
use crate::db::{get_all_json, get_json, new_id, now_iso, Db};
use crate::error::{ApiError, ApiResult};
use crate::scenario::digest_text;
use crate::scenario::schema::*;
use crate::scenario::Scenario;
use crate::store::BlobStore;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BUILDER_SCENARIO_ID: &str = "af-scenario-builder";
pub const BUILDER_TASK_KIND: &str = "scenario_builder";

#[derive(Debug, Clone)]
pub struct WorkspaceInfo {
    pub scenario_id: String,
    pub active_revision_id: Option<String>,
    pub builder_task_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct ApplyCommand {
    pub draft_id: String,
    pub expected_seq: i64,
    pub preview_digest: Option<String>,
    pub actor_id: String,
    pub source: String,
    pub source_ref: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceReadiness {
    pub state: String,
    pub model: Value,
    pub reasons: Vec<String>,
    pub can_create_business_task: bool,
}

#[derive(Clone)]
pub struct ScenarioService {
    pub config: Arc<Config>,
    pub db: Db,
    pub blobs: Arc<BlobStore>,
}

// F-16: the service is one type; behavior lives in focused modules.
mod agents;
mod connections;
mod domain;
mod drafts;
mod helpers;
mod revisions;
mod settings;
mod sources;
mod validation;
mod workspace;
use agents::*;
use connections::*;
use domain::*;
use drafts::*;
pub(crate) use helpers::*;
use revisions::*;
use settings::*;
use sources::*;
use validation::*;
use workspace::*;

#[cfg(test)]
mod phase_one_tests;
