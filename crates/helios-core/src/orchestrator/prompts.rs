//! Every prompt Helios composes, one function each.

use crate::gravity::Agent;

/// The Gravity Agent's voice: its system prompt plus the names of its Skills.
pub fn persona(agent: &Agent) -> String {
    let mut text = agent.system_prompt.trim().to_string();
    if !agent.skills.is_empty() {
        text.push_str("\n\n## Available skills\n");
        for (name, description) in &agent.skills {
            text.push_str(&format!("- {name} — {description}\n"));
        }
    }
    text.trim().to_string()
}

/// Client `system`/`developer` messages are appended to the persona, never replace it.
pub fn with_client_instructions(mut system: String, instructions: Option<&str>) -> String {
    if let Some(instructions) = instructions.filter(|i| !i.trim().is_empty()) {
        system.push_str("\n\n## Client instructions\n");
        system.push_str(instructions.trim());
    }
    system.trim().to_string()
}

/// Re-ask after an invalid plan.
pub fn repair(errors: &[String]) -> String {
    let list: String = errors.iter().map(|e| format!("- {e}\n")).collect();
    format!("The plan is invalid:\n{list}\nReply with the corrected plan as one JSON object only.")
}

/// The system message of the single agent of a SIMPLE run: it speaks to the user as the persona.
pub fn simple(agent: &Agent, task: &str, instructions: Option<&str>) -> String {
    let system = format!("{}\n\n## Your task\n{}", persona(agent), task.trim());
    with_client_instructions(system, instructions)
}

/// The acknowledgement of a COMPLEX request, in the persona's voice.
pub fn acknowledgement(agent: &Agent) -> String {
    format!(
        "{}\n\n## Now\nYou are acknowledging a request. In at most three sentences, confirm you understood it and \
         say you will take care of it. Do not answer it yet.",
        persona(agent)
    )
}

pub fn acknowledgement_request(request: &str, reasoning: &str) -> String {
    format!("Request:\n{request}\n\nHow it will be worked on: {reasoning}")
}

/// The system message of a worker.
pub fn worker(task: &str) -> String {
    format!(
        "{}\n\n## Helios worker rules\n- Stay within your task.\n- Use only the tools offered to you.\n\
         - You cannot ask the user questions.\n- End with a concise result: your last message is your output.",
        task.trim()
    )
}

/// What a worker is given to work on. `inputs` are the results of the steps it waits for.
pub fn worker_input(request: &str, earlier: &str, memory: Option<&str>, inputs: &serde_json::Value) -> String {
    let mut text = format!("## The user's request\n{request}");
    if !earlier.is_empty() {
        text.push_str(&format!("\n\n## Conversation before it\n{earlier}"));
    }
    if let Some(memory) = memory {
        text.push_str(&format!("\n\n{memory}"));
    }
    if inputs.as_array().is_some_and(|a| !a.is_empty()) {
        text.push_str(&format!("\n\n## Results of earlier steps\n```json\n{inputs}\n```"));
    }
    text
}

/// The system message of the final summary: the persona.
pub fn synthesis(agent: &Agent, instructions: Option<&str>) -> String {
    let system = format!(
        "{}\n\n## Now\nSummarise the following work results for the user. Answer the user's request directly. \
         Mention failures and missing parts honestly. Do not mention internal step numbers. Files listed in \
         `media_shown_to_user` have already been delivered to the user: refer to them, do not recreate them.",
        persona(agent)
    );
    with_client_instructions(system, instructions)
}

/// The system message of a control turn: a task is running while the user writes again.
pub fn control(agent: &Agent, snapshot: &serde_json::Value, instructions: Option<&str>) -> String {
    let system = format!(
        "{}\n\n## A task of yours is still running in this chat\nCurrent state:\n```json\n{snapshot}\n```\n\
         - If the user asks about progress, answer from this state.\n\
         - Only if the user asks to stop or cancel, call `helios_cancel_run` and quote their words.\n\
         - Otherwise answer them, and mention that the earlier task is still being worked on.",
        persona(agent)
    );
    with_client_instructions(system, instructions)
}

/// Appended to every planning prompt, whichever protocol is in use.
pub fn topics(known: &[String]) -> String {
    let mut text = String::from(
        "## Topics\nSet `topics` to what the latest request is about: up to 3 short lower-case phrases naming the \
         subject, not the kind of task. Leave it empty for small talk.",
    );
    if !known.is_empty() {
        text.push_str(&format!(
            " Earlier topics of this user are listed below; reuse one exactly when it is the same subject.\n- {}",
            known.join("\n- ")
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persona_and_client_instructions() {
        let agent = Agent {
            system_prompt: "You are Ada.".into(),
            skills: vec![("sql".into(), "Writes SQL".into())],
            ..Default::default()
        };
        let system = with_client_instructions(persona(&agent), Some("Answer in German."));
        assert_eq!(
            system,
            "You are Ada.\n\n## Available skills\n- sql — Writes SQL\n\n## Client instructions\nAnswer in German."
        );
        assert_eq!(with_client_instructions("P".into(), Some("  ")), "P");
    }
}
