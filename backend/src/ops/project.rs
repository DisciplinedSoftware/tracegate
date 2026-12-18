//! Projects and campaigns. A project owns its process definitions and their items; a campaign
//! groups related runs of one project for reporting. Ids never change, renaming included.
//! Projects are archived, never deleted: their history stays.

use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tracegate_types::{Campaign, Project};

use super::{Ctx, Op, op};
use crate::db::{self, new_id, now};
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "project_list",
            "GET",
            "/projects",
            "List the projects of the workspace, with how many processes and items each holds. `default_project_id` is where new processes go when no project is named. Archived projects are left out unless `include_archived` is true.",
            project_list,
        ),
        op("project_get", "GET", "/projects/{project_id}", "Get one project with its processes and campaigns.", project_get),
        op(
            "project_create",
            "POST",
            "/projects",
            "Create a project: it owns the processes created in it and their items.",
            project_create,
        ),
        op(
            "project_update",
            "PATCH",
            "/projects/{project_id}",
            "Rename a project, change its description, or archive it (`archived: true`; false reopens it). Its id stays. Nothing new can be created in an archived project; its history stays.",
            project_update,
        ),
        op(
            "campaign_list",
            "GET",
            "/projects/{project_id}/campaigns",
            "List the campaigns of a project, with how many items each holds.",
            campaign_list,
        ),
        op(
            "campaign_create",
            "POST",
            "/projects/{project_id}/campaigns",
            "Create a campaign in a project: it groups related runs for reporting. Items join it with `campaign_id` on item_create; the items their call activities create join it too.",
            campaign_create,
        ),
        op(
            "campaign_update",
            "PATCH",
            "/campaigns/{campaign_id}",
            "Rename a campaign or change its description.",
            campaign_update,
        ),
    ]
}

const PROJECT_COLS: &str = "id, name, description, created_at, updated_at, archived_at";
const CAMPAIGN_COLS: &str = "id, project_id, name, description, created_at, updated_at";

fn project_from_row(r: &Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: r.get(0)?,
        name: r.get(1)?,
        description: r.get(2)?,
        created_at: r.get(3)?,
        updated_at: r.get(4)?,
        archived_at: r.get(5)?,
    })
}

fn campaign_from_row(r: &Row) -> rusqlite::Result<Campaign> {
    Ok(Campaign {
        id: r.get(0)?,
        project_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

pub fn load_project(ctx: &Ctx, id: &str) -> Result<Project> {
    ctx.tx
        .query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"), [id], project_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("project", id))
}

fn load_campaign(ctx: &Ctx, id: &str) -> Result<Campaign> {
    ctx.tx
        .query_row(&format!("SELECT {CAMPAIGN_COLS} FROM campaigns WHERE id = ?1"), [id], campaign_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("campaign", id))
}

fn counts(ctx: &Ctx, project: &Project) -> Result<Value> {
    let (processes, items): (i64, i64) = ctx.tx.query_row(
        "SELECT (SELECT COUNT(*) FROM processes WHERE project_id = ?1),
                (SELECT COUNT(*) FROM items JOIN processes p ON p.id = items.process_id WHERE p.project_id = ?1)",
        [&project.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut value = serde_json::to_value(project)?;
    value["process_count"] = json!(processes);
    value["item_count"] = json!(items);
    Ok(value)
}

fn name_of(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::invalid("name is required"));
    }
    Ok(name.to_string())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// Also list archived projects. Default false.
    #[serde(default)]
    include_archived: bool,
}

fn project_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {PROJECT_COLS} FROM projects WHERE ?1 OR archived_at IS NULL ORDER BY name COLLATE NOCASE, created_at"
    ))?;
    let projects = stmt.query_map([input.include_archived], project_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let projects = projects.iter().map(|p| counts(ctx, p)).collect::<Result<Vec<_>>>()?;
    Ok(json!({ "projects": projects, "default_project_id": db::default_project_id(ctx.tx)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProjectId {
    project_id: String,
}

fn project_get(ctx: &Ctx, input: ProjectId) -> Result<Value> {
    let project = load_project(ctx, &input.project_id)?;
    let mut value = counts(ctx, &project)?;
    let mut stmt = ctx.tx.prepare(
        "SELECT id, name, version, updated_at FROM processes WHERE project_id = ?1 ORDER BY name COLLATE NOCASE, created_at",
    )?;
    let processes: Vec<Value> = stmt
        .query_map([&project.id], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                       "version": r.get::<_, i64>(2)?, "updated_at": r.get::<_, String>(3)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    value["processes"] = json!(processes);
    value["campaigns"] = campaign_list(ctx, ProjectId { project_id: project.id.clone() })?["campaigns"].take();
    value["is_default"] = json!(db::default_project_id(ctx.tx)? == project.id);
    Ok(value)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    name: String,
    description: Option<String>,
}

fn project_create(ctx: &Ctx, input: CreateInput) -> Result<Value> {
    let (id, at) = (new_id("prj"), now());
    ctx.tx.execute(
        "INSERT INTO projects (id, name, description, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![id, name_of(&input.name)?, input.description.unwrap_or_default(), at],
    )?;
    counts(ctx, &load_project(ctx, &id)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateInput {
    project_id: String,
    name: Option<String>,
    description: Option<String>,
    /// True archives the project, false reopens it.
    archived: Option<bool>,
}

fn project_update(ctx: &Ctx, input: UpdateInput) -> Result<Value> {
    let mut project = load_project(ctx, &input.project_id)?;
    if let Some(name) = &input.name {
        project.name = name_of(name)?;
    }
    if let Some(description) = input.description {
        project.description = description;
    }
    let at = now();
    match input.archived {
        Some(true) if project.archived_at.is_none() => {
            if db::default_project_id(ctx.tx)? == project.id {
                return Err(AppError::conflict("the default project cannot be archived"));
            }
            project.archived_at = Some(at.clone());
        }
        Some(false) => project.archived_at = None,
        _ => {}
    }
    ctx.tx.execute(
        "UPDATE projects SET name = ?2, description = ?3, archived_at = ?4, updated_at = ?5 WHERE id = ?1",
        params![project.id, project.name, project.description, project.archived_at, at],
    )?;
    counts(ctx, &load_project(ctx, &project.id)?)
}

fn campaign_list(ctx: &Ctx, input: ProjectId) -> Result<Value> {
    load_project(ctx, &input.project_id)?;
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {CAMPAIGN_COLS}, (SELECT COUNT(*) FROM items WHERE campaign_id = campaigns.id) FROM campaigns
         WHERE project_id = ?1 ORDER BY created_at"
    ))?;
    let campaigns: Vec<Value> = stmt
        .query_map([&input.project_id], |r| {
            let mut value = serde_json::to_value(campaign_from_row(r)?).unwrap_or_default();
            value["item_count"] = json!(r.get::<_, i64>(6)?);
            Ok(value)
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "campaigns": campaigns }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CampaignCreateInput {
    project_id: String,
    name: String,
    description: Option<String>,
}

fn campaign_create(ctx: &Ctx, input: CampaignCreateInput) -> Result<Campaign> {
    let project = load_project(ctx, &input.project_id)?;
    if project.archived_at.is_some() {
        return Err(AppError::conflict(format!("project '{}' is archived: nothing new goes into it", project.name)));
    }
    let (id, at) = (new_id("cmp"), now());
    ctx.tx.execute(
        "INSERT INTO campaigns (id, project_id, name, description, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, project.id, name_of(&input.name)?, input.description.unwrap_or_default(), at],
    )?;
    load_campaign(ctx, &id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CampaignUpdateInput {
    campaign_id: String,
    name: Option<String>,
    description: Option<String>,
}

fn campaign_update(ctx: &Ctx, input: CampaignUpdateInput) -> Result<Campaign> {
    let mut campaign = load_campaign(ctx, &input.campaign_id)?;
    if let Some(name) = &input.name {
        campaign.name = name_of(name)?;
    }
    if let Some(description) = input.description {
        campaign.description = description;
    }
    ctx.tx.execute(
        "UPDATE campaigns SET name = ?2, description = ?3, updated_at = ?4 WHERE id = ?1",
        params![campaign.id, campaign.name, campaign.description, now()],
    )?;
    load_campaign(ctx, &campaign.id)
}
