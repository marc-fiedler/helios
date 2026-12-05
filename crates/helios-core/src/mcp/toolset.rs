//! The functions of the servers granted to one worker, as `<server>__<function>` tools.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use super::pool::McpServer;
use crate::providers::ToolSpec;
use crate::runs::agent_loop::{ToolExecutor, ToolOutput};

/// Function names longer than this are refused by OpenAI-compatible APIs.
const MAX_NAME: usize = 64;
/// Results are cut to this size for the model.
pub const RESULT_LIMIT: usize = 32_000;

fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// `<server>__<function>`, valid and unique within `taken`.
pub fn tool_name(server: &str, function: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let function: String = safe(function).chars().take(MAX_NAME - 3).collect();
    let server: String = safe(server).chars().take(MAX_NAME.saturating_sub(function.len() + 2)).collect();
    let base = format!("{server}__{function}");
    let mut name = base.clone();
    let mut n = 2;
    while taken(&name) {
        let suffix = format!("_{n}");
        name = format!("{}{suffix}", &base[..base.len().min(MAX_NAME - suffix.len())]);
        n += 1;
    }
    name
}

#[derive(Default)]
pub struct McpToolset {
    functions: HashMap<String, (Arc<McpServer>, String)>,
    specs: Vec<ToolSpec>,
}

impl McpToolset {
    pub fn add(&mut self, server: Arc<McpServer>) {
        for function in &server.functions {
            let name = tool_name(&server.name, &function.name, &|n| self.functions.contains_key(n));
            self.specs.push(ToolSpec {
                name: name.clone(),
                description: function.description.clone(),
                parameters: function.schema.clone(),
            });
            self.functions.insert(name, (server.clone(), function.name.clone()));
        }
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.specs.clone()
    }
}

#[async_trait]
impl ToolExecutor for McpToolset {
    fn source(&self, name: &str) -> Option<&'static str> {
        self.functions.contains_key(name).then_some("mcp")
    }

    async fn execute(&self, name: &str, arguments: Value) -> ToolOutput {
        let Some((server, function)) = self.functions.get(name) else {
            return ToolOutput::error(format!("there is no tool {name:?}"));
        };
        let result = server.call(function, arguments).await;
        let mut output =
            ToolOutput { content: result.text, media: result.media, is_error: result.is_error, full: None };
        if let Some((end, _)) = output.content.char_indices().nth(RESULT_LIMIT) {
            let cut = format!("{}\n… [truncated]", &output.content[..end]);
            output.full = Some(std::mem::replace(&mut output.content, cut));
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_valid_unique_and_keep_the_function() {
        let none = |_: &str| false;
        assert_eq!(tool_name("jira-readonly", "search", &none), "jira-readonly__search");
        assert_eq!(tool_name("My Tool.v2", "get/item", &none), "My_Tool_v2__get_item");
        let long = tool_name(&"s".repeat(80), "search_incidents", &none);
        assert_eq!(long.len(), 64);
        assert!(long.ends_with("__search_incidents"));
        assert!(tool_name("a", &"f".repeat(100), &none).len() <= 64);
        assert_eq!(tool_name("a", "b", &|n| n == "a__b"), "a__b_2");
    }
}
