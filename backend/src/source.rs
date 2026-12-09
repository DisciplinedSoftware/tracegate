//! The text ("code") forms of a process: YAML, JSON and BPMN 2.0 XML.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::db::Process;
use crate::error::{AppError, Result};
use crate::model::ProcessSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Tracegate's own readable form. Keeps everything, including VSM elements.
    Yaml,
    /// Same content as YAML.
    Json,
    /// BPMN 2.0 XML with diagram interchange, as read and written by Camunda Modeler and bpmn.io.
    Bpmn,
}

impl Format {
    pub fn detect(text: &str) -> Format {
        match text.trim_start().chars().next() {
            Some('<') => Format::Bpmn,
            Some('{') => Format::Json,
            _ => Format::Yaml,
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Format::Yaml => "yaml",
            Format::Json => "json",
            Format::Bpmn => "bpmn",
        }
    }
    pub fn media_type(self) -> &'static str {
        match self {
            Format::Yaml => "application/yaml",
            Format::Json => "application/json",
            Format::Bpmn => "application/xml",
        }
    }
}

/// Parses a process definition. Returns the content plus import remarks (BPMN elements that were simplified or skipped).
pub fn parse(format: Option<Format>, text: &str) -> Result<(ProcessSource, Vec<String>)> {
    parse_with(format, text, &crate::bpmn::Resources::new())
}

/// The same, with the files a BPMN file refers to (scripts kept outside it): their text by name.
/// YAML and JSON hold everything themselves; resources given with them are not looked at.
pub fn parse_with(
    format: Option<Format>,
    text: &str,
    resources: &crate::bpmn::Resources,
) -> Result<(ProcessSource, Vec<String>)> {
    match format.unwrap_or_else(|| Format::detect(text)) {
        Format::Yaml => serde_yaml_ng::from_str(text)
            .map(|s| (s, Vec::new()))
            .map_err(|e| AppError::invalid(format!("YAML is not a valid process: {e}"))),
        Format::Json => serde_json::from_str(text)
            .map(|s| (s, Vec::new()))
            .map_err(|e| AppError::invalid(format!("JSON is not a valid process: {e}"))),
        Format::Bpmn => crate::bpmn::import_with(text, resources),
    }
}

pub fn render(format: Format, p: &Process) -> Result<String> {
    let source = ProcessSource {
        name: Some(p.name.clone()),
        description: (!p.description.is_empty()).then(|| p.description.clone()),
        nodes: p.graph.nodes.clone(),
        edges: p.graph.edges.clone(),
    };
    match format {
        Format::Yaml => serde_yaml_ng::to_string(&source).map_err(|e| AppError::Internal(e.to_string())),
        Format::Json => Ok(serde_json::to_string_pretty(&source)?),
        Format::Bpmn => Ok(crate::bpmn::export(p)),
    }
}
