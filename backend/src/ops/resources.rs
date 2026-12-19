//! Resource locks and capacity: what is held, what waits and why, the limits (see `crate::locks`).

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{Ctx, Op, op};
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "resource_status",
            "GET",
            "/resources",
            "What the workspace's work holds and waits for: each resource lock and capacity slot held (by which job or external request, of which item, since when, and whether its outcome is in doubt), the work waiting for them in queue order with why, and each capacity pool's limit and use. `item_id`: only what concerns that item.",
            resource_status,
        ),
        op(
            "capacity_set",
            "PUT",
            "/capacity/{name}",
            "Set the limit of a counted capacity pool shared by every command and external action of the workspace that asks for its slots (`run.capacity`, `data.external.capacity`). A lower limit applies to what is handed out from now on: running work is not stopped.",
            capacity_set,
        ),
        op(
            "hold_release",
            "POST",
            "/holds/{hold_id}/release",
            "Release a resource lock or capacity slot whose work is in doubt (its worker stopped reporting, or a protected command was left unresolved) or has ended, once a person has made sure nothing is still using it. Work that is running and reporting keeps what it holds. A reason is required and kept.",
            hold_release,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusInput {
    /// Only what concerns this item.
    item_id: Option<String>,
}

fn resource_status(ctx: &Ctx, input: StatusInput) -> Result<Value> {
    crate::locks::status(ctx, input.item_id.as_deref())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CapacityInput {
    /// The pool's name: letters, digits, '_' and '-'.
    name: String,
    /// How many slots may be in use at once. 0 hands nothing more out.
    slots: i64,
}

fn capacity_set(ctx: &Ctx, input: CapacityInput) -> Result<Value> {
    crate::locks::set_capacity(ctx, input.name.trim(), input.slots)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReleaseInput {
    hold_id: String,
    /// What was checked: why nothing uses it any more.
    reason: String,
    /// Who releases it, kept with the hold.
    actor: Option<String>,
}

fn hold_release(ctx: &Ctx, input: ReleaseInput) -> Result<Value> {
    if input.reason.trim().is_empty() {
        return Err(AppError::invalid("say what was checked (reason): a lock in doubt is released only on a person's word"));
    }
    crate::locks::release_by_hand(ctx, &input.hold_id, input.actor.as_deref().unwrap_or("").trim(), input.reason.trim())
}
