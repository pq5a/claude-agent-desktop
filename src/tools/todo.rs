//! TodoWrite: the task list the agent keeps for multi-step work (shown in the side panel).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    /// `pending`, `in_progress`, or `completed`.
    pub status: String,
    #[serde(
        default,
        rename = "activeForm",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_form: Option<String>,
}

/// Parses and validates the `todos` argument.
pub fn parse(input: &Value) -> Result<Vec<Todo>, String> {
    let list = input
        .get("todos")
        .cloned()
        .ok_or("Missing required argument 'todos'.")?;
    let todos: Vec<Todo> =
        serde_json::from_value(list).map_err(|e| format!("Invalid todos list: {e}"))?;
    for todo in &todos {
        if !matches!(
            todo.status.as_str(),
            "pending" | "in_progress" | "completed"
        ) {
            return Err(format!(
                "Invalid status '{}' for '{}'. Use pending, in_progress, or completed.",
                todo.status, todo.content
            ));
        }
    }
    if todos.iter().filter(|t| t.status == "in_progress").count() > 1 {
        return Err("Only one task may be in_progress at a time.".into());
    }
    Ok(todos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_valid_list() {
        let input = json!({"todos": [
            {"content": "Read code", "status": "completed", "activeForm": "Reading code"},
            {"content": "Fix bug", "status": "in_progress"}
        ]});
        let list = parse(&input).expect("valid");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].active_form.as_deref(), Some("Reading code"));
    }

    #[test]
    fn rejects_bad_status_and_double_in_progress() {
        assert!(parse(&json!({"todos": [{"content": "x", "status": "done"}]})).is_err());
        assert!(parse(&json!({"todos": [
            {"content": "a", "status": "in_progress"},
            {"content": "b", "status": "in_progress"}
        ]}))
        .is_err());
    }
}
