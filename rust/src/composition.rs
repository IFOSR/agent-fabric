//! The only place where a deployment selects concrete business implementations.
//! Default remains the existing credit product. A new customer may add an adapter
//! and change this assembly without editing AF's runtime or governance mechanisms.
use crate::domain::adapter::DomainAdapter;

pub fn domain_adapter() -> &'static dyn DomainAdapter {
    #[cfg(feature = "vertical-credit")]
    {
        &crate::verticals::credit::CreditAdapter
    }
    #[cfg(not(feature = "vertical-credit"))]
    {
        &crate::domain::adapter::GenericAdapter
    }
}

pub fn default_scenario_dir() -> &'static str {
    #[cfg(feature = "vertical-credit")]
    {
        "scenarios/bank-credit-research"
    }
    #[cfg(not(feature = "vertical-credit"))]
    {
        "scenario"
    }
}

/// Additive audit metadata, deliberately excluded from business scenario/report digests.
/// Historical records are not relabelled with the currently running implementation.
pub fn implementation() -> serde_json::Value {
    let adapter = domain_adapter();
    serde_json::json!({"frameworkVersion":env!("CARGO_PKG_VERSION"),"adapterId":adapter.id(),
        "adapterVersion":adapter.version(),"implementationDigest":env!("AF_IMPLEMENTATION_DIGEST"),"adapterApiVersion":1})
}
