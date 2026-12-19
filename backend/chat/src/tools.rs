//! What a chat may do: the public operations, as tools. The workers' internal operations are not
//! among them, and an operation that changes something waits for the person (see `ChatSession`).

use serde_json::Value;
use tracegate::ops;

/// One tool: an operation of `ops::agent_surface()`.
#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema of the input object.
    pub schema: Value,
    /// Whether calling it changes something (then the person is asked first).
    pub changes: bool,
}

/// Every tool a chat is offered.
pub fn catalog() -> Vec<ToolDef> {
    ops::agent_surface()
        .map(|op| ToolDef { name: op.name, description: op.summary, schema: op.schema.clone(), changes: op.mutating() })
        .collect()
}

/// Whether `name` is a tool a chat may call, and whether it changes something.
pub fn lookup(name: &str) -> Option<ToolDef> {
    ops::find_for_agents(name).map(|op| ToolDef {
        name: op.name,
        description: op.summary,
        schema: op.schema.clone(),
        changes: op.mutating(),
    })
}

/// Whether `input` can be an input of `tool`: an object with every field its schema requires.
pub fn check_input(tool: &ToolDef, input: &Value) -> Result<(), String> {
    let Some(fields) = input.as_object() else {
        return Err(format!("INVALID_JSON: the input of {} must be a JSON object", tool.name));
    };
    let required = tool.schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let missing: Vec<&str> = required.filter(|r| !fields.contains_key(*r)).collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("INVALID_JSON: {} needs {}; send the whole input again", tool.name, missing.join(", ")))
    }
}

/// What the model is told, before anything the person says.
pub fn system_prompt() -> String {
    format!(
        "You help a person author and follow processes in Tracegate, a desktop program that runs on \
         their own computer. You work only through the tools given to you, which are Tracegate's \
         public operations; they act on the person's workspace.\n\n{}\n\n\
         Read before you change: look at a process (process_get or process_export) before editing it. \
         Every tool that changes something waits until the person allows it, unless they let you make \
         changes on your own for this conversation; when they decline, do not try the same change another \
         way, ask what they want instead. Commands written into a process run on this computer as this \
         person when an item reaches them: never add or change a command the person did not ask for, and \
         say plainly which commands a change adds. Keep answers short; say what you changed and where.",
        tracegate::mcp::INSTRUCTIONS
    )
}
