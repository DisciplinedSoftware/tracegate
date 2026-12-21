//! Example templates and an example DMN file, so a fresh install has something to start from.

use serde_json::{Value, json};

use crate::db::App;
use crate::error::Result;

const EXAMPLES: &[&str] = &[
    include_str!("../../examples/codebase-port.yaml"),
    include_str!("../../examples/delivery-value-stream.yaml"),
    include_str!("../../examples/automated-checks.yaml"),
    include_str!("../../examples/module-checks.yaml"),
    include_str!("../../examples/change-review.yaml"),
    include_str!("../../examples/dinner-booking.yaml"),
    include_str!("../../examples/evidence-check.yaml"),
    include_str!("../../examples/investigation-recheck.yaml"),
    include_str!("../../examples/external-batch.yaml"),
    include_str!("../../examples/guided-port.yaml"),
    include_str!("../../examples/checked-report.yaml"),
];

/// The DMN file the dinner example takes its decisions from, and the id of its definitions.
const DINNER_DMN: (&str, &str) = ("dinner", include_str!("../../examples/dinner.dmn"));

/// Guidance attached to nodes of the porting template: `(node id, note)`.
const PORT_NOTES: &[(&str, &str)] = &[
    ("files_mapped", "Pass when every source file has a named target module or an explicit 'not ported' decision."),
    ("golden_ok", "Pass when the reference outputs are reproducible from a clean checkout of the original code."),
    ("checks_pass", "Pass when build, lints and unit tests are green on the commit under review."),
    ("within_tolerance", "Attach the comparison report. A 'no' sends the item back to wait for the next commit."),
    ("approved", "Record who approved and attach the sign-off document on the Sign-off action."),
];

/// Adds each example template that is not there yet. Returns the names added.
pub fn seed(app: &App) -> Result<Vec<String>> {
    let existing = app.run("template_list", json!({}), "cli")?;
    let have: Vec<&str> = existing["templates"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
    let mut added = Vec::new();
    // The decisions first, so that the example naming them is saved without a remark.
    let stored = app.run("decision_list", json!({}), "cli")?;
    if !stored["decisions"].as_array().is_some_and(|files| files.iter().any(|f| f["key"] == DINNER_DMN.0)) {
        app.run("decision_import", json!({ "source": DINNER_DMN.1 }), "cli")?;
    }
    for (i, text) in EXAMPLES.iter().enumerate() {
        let (parsed, _) = crate::source::parse(Some(crate::source::Format::Yaml), text)?;
        let name = parsed.name.unwrap_or_default();
        if have.contains(&name.as_str()) {
            continue;
        }
        let created: Value =
            app.run("process_create", json!({ "is_template": true, "source": text, "format": "yaml" }), "cli")?;
        if i == 0 {
            for (node, body) in PORT_NOTES {
                app.run(
                    "note_add",
                    json!({ "process_id": created["id"], "node_id": node, "body": body, "author": "Tracegate" }),
                    "cli",
                )?;
            }
        }
        added.push(name);
    }
    Ok(added)
}
