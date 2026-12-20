//! Slash commands typed in the input box.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    Model(Option<String>),
    Permissions(Option<String>),
    Clear,
    Cost,
    Compact,
    Resume(Option<String>),
    Init,
    Cd(String),
    Help,
    Unknown(String),
}

/// Returns `None` when the input is an ordinary message.
pub fn parse(input: &str) -> Option<SlashCommand> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("").to_lowercase();
    let arg = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(match name.as_str() {
        "model" => SlashCommand::Model(arg),
        "permissions" | "permission" => SlashCommand::Permissions(arg),
        "clear" | "new" => SlashCommand::Clear,
        "cost" => SlashCommand::Cost,
        "compact" => SlashCommand::Compact,
        "resume" => SlashCommand::Resume(arg),
        "init" => SlashCommand::Init,
        "cd" => match arg {
            Some(path) => SlashCommand::Cd(path),
            None => SlashCommand::Unknown("cd needs a folder, e.g. /cd C:\\Projects\\site".into()),
        },
        "help" | "?" => SlashCommand::Help,
        other => SlashCommand::Unknown(other.to_string()),
    })
}

pub const HELP_TEXT: &str = "Slash commands:\n\
/model [name]        Show or change the model (Sonnet 5.5, Opus 5.5, Haiku 5.5)\n\
/permissions [mode]  Show or change the permission mode: ask, accept, full, plan\n\
/clear               Start a fresh conversation (the old one stays saved)\n\
/cost                Show token usage and estimated cost for this session\n\
/compact             Summarize the conversation to free up context\n\
/resume [id]         Reopen a saved session (no id: show the list)\n\
/init                Ask the agent to create a CLAUDE.md for this project\n\
/cd <folder>         Change the working folder\n\
/help                Show this list";

/// Commands that are typed as text and listed in the suggestion popup.
pub const SUGGESTIONS: [(&str, &str); 9] = [
    ("/model", "Change the model"),
    ("/permissions", "Change the permission mode"),
    ("/clear", "Start a fresh conversation"),
    ("/cost", "Show session usage and cost"),
    ("/compact", "Summarize to shorten the conversation"),
    ("/resume", "Reopen a past session"),
    ("/init", "Create a CLAUDE.md for this project"),
    ("/cd", "Change the working folder"),
    ("/help", "List commands"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_not_a_command() {
        assert_eq!(parse("fix the login page"), None);
    }

    #[test]
    fn parses_commands_and_arguments() {
        assert_eq!(
            parse("/model opus"),
            Some(SlashCommand::Model(Some("opus".into())))
        );
        assert_eq!(parse("/permissions"), Some(SlashCommand::Permissions(None)));
        assert_eq!(parse("/CLEAR"), Some(SlashCommand::Clear));
        assert_eq!(
            parse("/cd C:\\Projects\\site"),
            Some(SlashCommand::Cd("C:\\Projects\\site".into()))
        );
        assert!(matches!(parse("/cd"), Some(SlashCommand::Unknown(_))));
        assert!(matches!(parse("/bogus"), Some(SlashCommand::Unknown(_))));
    }
}
