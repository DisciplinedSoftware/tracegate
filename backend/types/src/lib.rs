//! Data types shared by the desktop runtime (`tracegate`) and the publication service
//! (`tracegate-share`). This crate holds records and identifiers, and the one way both sides merge
//! campaign reports of several projects (`report`). It has no storage, no engine and no network
//! code, so depending on it never brings the workflow runtime along.

use serde::{Deserialize, Serialize};

pub mod publication;
pub mod report;

/// The version of the shared records. A reader refuses records of a major version it does not know.
pub const SCHEMA_VERSION: u32 = 1;

/// A project: what a person works on. It owns its process definitions, items, executions and
/// reports. Its id never changes, also when it is renamed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
    /// When the project was archived. An archived project keeps its history.
    pub archived_at: Option<String>,
}

/// A campaign groups related runs of one project for reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Campaign {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
}

/// What a service answers at `GET /api/health`: who it is and what it can do. The desktop
/// runtime says `role: "owner"`, the publication service `role: "share"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: String,
    pub name: String,
    pub role: String,
    pub version: String,
    pub schema_version: u32,
}
