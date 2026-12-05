//! Project and chat resolution (docs/CHAT_API.md §5).

use uuid::Uuid;

use crate::error::{Error, Result};

/// Namespace of derived chat ids; changing it would split ongoing conversations.
const CHAT_NAMESPACE: Uuid = Uuid::from_u128(0x7f1d3c62_9a0e_4b8f_9d2a_48e11505c4a7);

/// Singularity collection names are limited to this length.
const MAX_COLLECTION: usize = 64;

/// Validate a project name: `A-Za-z0-9_-`, short enough that prefix + name is a valid collection.
pub fn validate_project(name: &str, prefix: &str) -> Result<()> {
    let max = MAX_COLLECTION.saturating_sub(prefix.len());
    let valid_alphabet = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if name.is_empty() || name.len() > max || !valid_alphabet {
        return Err(Error::InvalidProject(format!(
            "invalid project name: use 1–{max} characters of A-Z, a-z, 0-9, '_' and '-'"
        )));
    }
    Ok(())
}

/// The chat id a client without chat support gets: stable for the same caller, project, Agent and
/// first user message, so a resent history stays one chat.
pub fn derived_chat_id(user_fp: &str, project: &str, agent_id: &str, first_user_message: &str) -> Uuid {
    let name = [user_fp, &project.to_lowercase(), agent_id, first_user_message.trim()].join("\u{1f}");
    Uuid::new_v5(&CHAT_NAMESPACE, name.as_bytes())
}

pub fn chat_title(first_user_message: &str) -> String {
    let line = first_user_message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = line.chars().take(80).collect();
    if title.is_empty() {
        title = "Chat".into();
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names() {
        let prefix = "helios-project-";
        validate_project("acme_2-B", prefix).unwrap();
        validate_project(&"a".repeat(49), prefix).unwrap();
        for bad in ["", "a b", "ä", "a/b", &"a".repeat(50)] {
            assert!(validate_project(bad, prefix).is_err(), "{bad}");
        }
    }

    #[test]
    fn derived_chat_ids_are_stable_and_scoped() {
        let id = derived_chat_id("fp", "Acme", "agent", "hello ");
        assert_eq!(id, derived_chat_id("fp", "acme", "agent", "hello"));
        for other in [("fp2", "acme", "agent", "hello"), ("fp", "b", "agent", "hello"), ("fp", "acme", "x", "hello")] {
            assert_ne!(id, derived_chat_id(other.0, other.1, other.2, other.3));
        }
        assert_eq!(chat_title("  a\n\n b "), "a b");
        assert_eq!(chat_title(&"x".repeat(200)).len(), 80);
    }
}
