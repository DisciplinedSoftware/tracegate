//! `tracegate mcp --chat <conversation>`: the MCP server an outside agent (Copilot) is given. Its
//! calls go through the conversation on the running desktop, so they wait for the person's
//! approval and are recorded as the chat's, whatever the agent itself asks or not.

use std::path::Path;

use serde_json::Value;
use tracegate::error::{AppError, Result};
use tracegate::ops::Runner;
use tracegate::owner::read_owner_info;

pub struct ChatBridge {
    url: String,
    token: String,
    agent: ureq::Agent,
}

impl ChatBridge {
    /// The conversation `session` of the desktop that runs the workspace in `data_dir`.
    pub fn find(data_dir: &Path, session: &str) -> Option<ChatBridge> {
        let info = read_owner_info(data_dir)?;
        Some(ChatBridge::new(&info.url, &info.token, session))
    }

    pub fn new(base: &str, token: &str, session: &str) -> ChatBridge {
        // A change waits for the person, as long as they take.
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build();
        ChatBridge {
            url: format!("{}/api/chat/sessions/{session}/tools", base.trim_end_matches('/')),
            token: token.to_string(),
            agent: agent.into(),
        }
    }
}

impl Runner for ChatBridge {
    fn call(&self, name: &str, input: Value, _source: &'static str) -> Result<Value> {
        let mut response = self
            .agent
            .post(format!("{}/{name}", self.url))
            .header("authorization", format!("Bearer {}", self.token))
            .send_json(input)
            .map_err(|e| AppError::Internal(format!("Tracegate did not answer: {e}")))?;
        let status = response.status().as_u16();
        let value: Value = response.body_mut().read_json().unwrap_or(Value::Null);
        let output = value["output"].as_str().unwrap_or_default().to_string();
        match status {
            200 if value["ok"] == true => Ok(serde_json::from_str(&output).unwrap_or(Value::String(output))),
            200 => Err(AppError::Invalid(output)),
            404 => Err(AppError::NotFound("this conversation is closed".into())),
            _ => Err(AppError::Internal(value["error"]["message"].as_str().unwrap_or("Tracegate refused the call").to_string())),
        }
    }
}
