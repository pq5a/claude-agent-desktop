//! Tool definitions sent to the Messages API. Names and argument shapes follow Claude Code.

use serde_json::{json, Value};

/// All tool definitions, in the `tools` array format the API expects.
pub fn definitions(shell_name: &str) -> Value {
    let bash_description = format!(
        "Runs a command in the working folder using {shell_name} and returns its stdout, stderr, and exit code. \
         Use it for builds, tests, git commands that are not destructive, and other project tooling. \
         Do not use it to read or edit files when Read, Edit, or Grep will do. Commands that run longer than the timeout are stopped."
    );
    json!([
        {
            "name": "Read",
            "description": "Reads a text file inside the working folder and returns it with line numbers. Use offset and limit to read part of a large file. Always read a file before editing it.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "description": "Path to the file, relative to the working folder or absolute inside it."},
                    "offset": {"type": "integer", "description": "1-based line number to start from."},
                    "limit": {"type": "integer", "description": "Maximum number of lines to return (default 2000)."}
                },
                "required": ["file_path"]
            }
        },
        {
            "name": "Write",
            "description": "Creates a file or replaces its entire contents. Prefer Edit or MultiEdit for changes to existing files. Creates parent folders as needed.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "content": {"type": "string", "description": "The full new file contents."}
                },
                "required": ["file_path", "content"]
            }
        },
        {
            "name": "Edit",
            "description": "Replaces one exact occurrence of old_string with new_string in a file. old_string must match the file exactly (including indentation) and must be unique unless replace_all is true. Read the file first.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {"type": "string", "description": "Exact text to replace. Include enough context to make it unique."},
                    "new_string": {"type": "string", "description": "Replacement text."},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)."}
                },
                "required": ["file_path", "old_string", "new_string"]
            }
        },
        {
            "name": "MultiEdit",
            "description": "Applies several Edit operations to one file in order. Either all of them succeed and are saved, or none are saved. Use it when one file needs several related changes.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": {"type": "string"},
                                "new_string": {"type": "string"},
                                "replace_all": {"type": "boolean"}
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["file_path", "edits"]
            }
        },
        {
            "name": "LS",
            "description": "Lists the entries in a folder inside the working folder. Folders are shown first with a trailing slash.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Folder to list (default: the working folder)."}
                }
            }
        },
        {
            "name": "Glob",
            "description": "Finds files by name pattern, such as \"**/*.rs\" or \"src/**/test_*.py\". Respects .gitignore. Returns the newest matches first.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Folder to search in (default: the working folder)."}
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "Grep",
            "description": "Searches file contents with a regular expression (Rust regex syntax). Respects .gitignore. output_mode is files_with_matches (default), content (matching lines with line numbers), or count.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression to search for."},
                    "path": {"type": "string", "description": "File or folder to search (default: the working folder)."},
                    "glob": {"type": "string", "description": "Only search files whose name matches, e.g. \"*.ts\"."},
                    "output_mode": {"type": "string", "enum": ["files_with_matches", "content", "count"]},
                    "-i": {"type": "boolean", "description": "Case-insensitive search."},
                    "head_limit": {"type": "integer", "description": "Maximum result lines (default 250)."}
                },
                "required": ["pattern"]
            }
        },
        {
            "name": "Bash",
            "description": bash_description,
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer", "description": "Timeout in seconds (default 120, maximum 600)."}
                },
                "required": ["command"]
            }
        },
        {
            "name": "TodoWrite",
            "description": "Creates and updates the task list shown to the user. Use it for multi-step work: create the list at the start, mark one item in_progress, and mark items completed as you finish them. Keep at most one in_progress item.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string", "description": "Imperative form, e.g. \"Fix the login redirect\"."},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]},
                                "activeForm": {"type": "string", "description": "Present-continuous form, e.g. \"Fixing the login redirect\"."}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }
        },
        {
            "name": "WebFetch",
            "description": "Fetches a web page (http or https) and returns its readable text. Use it for documentation the project depends on. The user must approve each domain.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string"}
                },
                "required": ["url"]
            }
        },
        {
            "name": "Delete",
            "description": "Moves a file or folder inside the working folder to .trash/. Nothing is permanently deleted.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"}
                },
                "required": ["file_path"]
            }
        },
        {
            "name": "ChangeFolder",
            "description": "Switches the working folder to another existing folder, such as when the user asks you to work on a different project. File tools are then restricted to the new folder. The user must approve the change.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Absolute path of the folder to work in."}
                },
                "required": ["path"]
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_definition_has_name_description_and_schema() {
        let defs = definitions("Git Bash");
        let list = defs.as_array().expect("array");
        assert_eq!(list.len(), 12);
        for def in list {
            assert!(def["name"].is_string());
            assert!(def["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(def["input_schema"]["type"], "object");
        }
    }
}
