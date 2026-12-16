//! Behavioral oracle scenario generation for migrated Sunrise plugins.

use crate::contracts::{CommandDecl, MigrationSpec, ScaffoldVariant};

pub fn command_success_message(command_name: &str) -> String {
    format!("Command /{command_name} executed.")
}

pub fn command_denial_message(command: &CommandDecl) -> String {
    command
        .permission_message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "You do not have permission to use /{}.",
                command.name.trim()
            )
        })
}

pub fn render_sim_toml(
    spec: &MigrationSpec,
    struct_name: &str,
    variant: ScaffoldVariant,
) -> String {
    let mut cases: Vec<(String, Vec<String>)> = Vec::new();

    for command in &spec.commands {
        let command_name = command.name.trim();
        if command_name.is_empty() {
            continue;
        }
        let success = command_success_message(command_name);
        let permission = command
            .permission
            .as_deref()
            .map(str::trim)
            .filter(|permission| !permission.is_empty());
        if let Some(permission) = permission {
            cases.push((
                "permission_denied".to_owned(),
                vec![
                    "join TestPlayer".to_owned(),
                    format!("assert_perm TestPlayer {permission} undefined"),
                    format!("cmd TestPlayer /{command_name}"),
                    format!("assert_msg {}", command_denial_message(command)),
                    format!("assert_no_msg {success}"),
                    "quit TestPlayer".to_owned(),
                ],
            ));
            cases.push((
                "permission_granted".to_owned(),
                vec![
                    "join TestPlayer".to_owned(),
                    format!("grant_perm TestPlayer {permission}"),
                    format!("assert_perm TestPlayer {permission} true"),
                    format!("cmd TestPlayer /{command_name}"),
                    format!("assert_msg {success}"),
                    "quit TestPlayer".to_owned(),
                ],
            ));
        } else {
            cases.push((
                format!("command_smoke_{}", sanitize_case_component(command_name)),
                vec![
                    "join TestPlayer".to_owned(),
                    format!("cmd TestPlayer /{command_name}"),
                    format!("assert_msg {success}"),
                    "quit TestPlayer".to_owned(),
                ],
            ));
        }
    }

    cases.push((
        "lifecycle_reload".to_owned(),
        vec![
            "join TestPlayer".to_owned(),
            "reload".to_owned(),
            "quit TestPlayer".to_owned(),
        ],
    ));

    if spec.sql.is_some() || variant == ScaffoldVariant::Storage {
        let mut actions = vec!["join TestPlayer".to_owned()];
        if let Some(command) = spec.commands.first() {
            let command_name = command.name.trim();
            if !command_name.is_empty() {
                if let Some(permission) = command
                    .permission
                    .as_deref()
                    .map(str::trim)
                    .filter(|permission| !permission.is_empty())
                {
                    actions.push(format!("grant_perm TestPlayer {permission}"));
                }
                actions.push(format!("cmd TestPlayer /{command_name}"));
                actions.push(format!(
                    "assert_msg {}",
                    command_success_message(command_name)
                ));
            }
        }
        actions.push("crash_restart".to_owned());
        actions.push("tick 2".to_owned());
        actions.push("quit TestPlayer".to_owned());
        cases.push(("crash_persistence".to_owned(), actions));
    }

    let mut lines = vec![format!("plugin_type = {}", toml_string(struct_name))];
    for (name, actions) in cases {
        lines.push(String::new());
        lines.push("[[cases]]".to_owned());
        lines.push(format!("name = {}", toml_string(&name)));
        lines.push("actions = [".to_owned());
        for action in actions {
            lines.push(format!("    {},", toml_string(&action)));
        }
        lines.push("]".to_owned());
    }
    lines.join("\n") + "\n"
}

pub fn render_default_sim_toml(plugin_name: &str, struct_name: &str) -> String {
    let command = plugin_name.replace('-', "_").to_ascii_lowercase();
    let actions = [
        "join TestPlayer".to_owned(),
        format!("cmd TestPlayer /{command}"),
        "assert_msg Hello, TestPlayer!".to_owned(),
        "tick 5".to_owned(),
        "quit TestPlayer".to_owned(),
    ];
    let mut lines = vec![
        format!("plugin_type = {}", toml_string(struct_name)),
        String::new(),
        "actions = [".to_owned(),
    ];
    for action in actions {
        lines.push(format!("    {},", toml_string(&action)));
    }
    lines.push("]".to_owned());
    lines.join("\n") + "\n"
}

fn sanitize_case_component(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "command".to_owned()
    } else {
        out
    }
}

fn toml_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{PermissionDecl, SqlSchema};
    use crate::sim::{parse_actions, parse_sim_scenario};

    fn base_spec() -> MigrationSpec {
        MigrationSpec {
            plugin_name: "demo".to_owned(),
            main_class: None,
            commands: Vec::new(),
            permissions: Vec::new(),
            event_handlers: Vec::new(),
            config: None,
            sql: None,
            capabilities: Vec::new(),
            findings: Vec::new(),
        }
    }

    fn command(
        name: &str,
        permission: Option<&str>,
        permission_message: Option<&str>,
    ) -> CommandDecl {
        CommandDecl {
            name: name.to_owned(),
            description: None,
            aliases: Vec::new(),
            permission: permission.map(str::to_owned),
            permission_message: permission_message.map(str::to_owned),
            usage: None,
        }
    }

    #[test]
    fn command_messages_use_defaults_and_overrides() {
        assert_eq!(command_success_message("hello"), "Command /hello executed.");
        let denied = command_denial_message(&command("hello", Some("demo.use"), None));
        assert_eq!(denied, "You do not have permission to use /hello.");
        let blank = command_denial_message(&command("hello", Some("demo.use"), Some("  ")));
        assert_eq!(blank, "You do not have permission to use /hello.");
        let custom = command_denial_message(&command(
            "hello",
            Some("demo.use"),
            Some("No demos for you."),
        ));
        assert_eq!(custom, "No demos for you.");
    }

    #[test]
    fn multi_case_scenario_covers_gated_ungated_and_lifecycle() {
        let mut spec = base_spec();
        spec.commands = vec![
            command("hello", Some("demo.use"), Some("No demos for you.")),
            command("ping", None, None),
        ];
        spec.permissions = vec![PermissionDecl {
            node: "demo.use".to_owned(),
            description: None,
            default: None,
        }];
        let content = render_sim_toml(&spec, "DemoPlugin", ScaffoldVariant::Standard);
        assert!(!content.contains("\n\nactions = ["));
        let scenario = parse_sim_scenario(&content)
            .unwrap_or_else(|err| panic!("oracle scenario should parse: {err}"));
        assert_eq!(scenario.plugin_type.as_deref(), Some("DemoPlugin"));
        assert!(scenario.actions.is_none());
        let cases = scenario
            .cases
            .unwrap_or_else(|| panic!("multi-case scenario should define cases"));
        let names: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "permission_denied",
                "permission_granted",
                "command_smoke_ping",
                "lifecycle_reload",
            ]
        );
        assert_eq!(
            cases[0].actions,
            vec![
                "join TestPlayer".to_owned(),
                "assert_perm TestPlayer demo.use undefined".to_owned(),
                "cmd TestPlayer /hello".to_owned(),
                "assert_msg No demos for you.".to_owned(),
                "assert_no_msg Command /hello executed.".to_owned(),
                "quit TestPlayer".to_owned(),
            ]
        );
        assert_eq!(
            cases[1].actions,
            vec![
                "join TestPlayer".to_owned(),
                "grant_perm TestPlayer demo.use".to_owned(),
                "assert_perm TestPlayer demo.use true".to_owned(),
                "cmd TestPlayer /hello".to_owned(),
                "assert_msg Command /hello executed.".to_owned(),
                "quit TestPlayer".to_owned(),
            ]
        );
        assert_eq!(
            cases[2].actions,
            vec![
                "join TestPlayer".to_owned(),
                "cmd TestPlayer /ping".to_owned(),
                "assert_msg Command /ping executed.".to_owned(),
                "quit TestPlayer".to_owned(),
            ]
        );
        assert_eq!(
            cases[3].actions,
            vec![
                "join TestPlayer".to_owned(),
                "reload".to_owned(),
                "quit TestPlayer".to_owned(),
            ]
        );
        for case in &cases {
            parse_actions(&case.actions.join("; "))
                .unwrap_or_else(|err| panic!("case '{}' actions should parse: {err}", case.name));
        }
    }

    #[test]
    fn crash_persistence_appears_for_sql_or_storage_variant() {
        let mut spec = base_spec();
        spec.commands = vec![command("save", Some("demo.save"), None)];
        spec.sql = Some(SqlSchema { tables: Vec::new() });
        let with_sql = render_sim_toml(&spec, "DemoPlugin", ScaffoldVariant::Standard);
        let scenario = parse_sim_scenario(&with_sql)
            .unwrap_or_else(|err| panic!("sql scenario should parse: {err}"));
        let cases = scenario.cases.unwrap_or_default();
        let crash = cases
            .iter()
            .find(|case| case.name == "crash_persistence")
            .unwrap_or_else(|| panic!("sql spec should emit crash_persistence"));
        assert_eq!(
            crash.actions,
            vec![
                "join TestPlayer".to_owned(),
                "grant_perm TestPlayer demo.save".to_owned(),
                "cmd TestPlayer /save".to_owned(),
                "assert_msg Command /save executed.".to_owned(),
                "crash_restart".to_owned(),
                "tick 2".to_owned(),
                "quit TestPlayer".to_owned(),
            ]
        );

        spec.sql = None;
        let storage = render_sim_toml(&spec, "DemoPlugin", ScaffoldVariant::Storage);
        let scenario = parse_sim_scenario(&storage)
            .unwrap_or_else(|err| panic!("storage scenario should parse: {err}"));
        assert!(
            scenario
                .cases
                .unwrap_or_default()
                .iter()
                .any(|case| case.name == "crash_persistence")
        );

        let standard = render_sim_toml(&spec, "DemoPlugin", ScaffoldVariant::Standard);
        let scenario = parse_sim_scenario(&standard)
            .unwrap_or_else(|err| panic!("standard scenario should parse: {err}"));
        assert!(
            !scenario
                .cases
                .unwrap_or_default()
                .iter()
                .any(|case| case.name == "crash_persistence")
        );
    }

    #[test]
    fn default_scenario_preserves_single_case_scaffold() {
        let content = render_default_sim_toml("my-plugin", "MyPlugin");
        let scenario = parse_sim_scenario(&content)
            .unwrap_or_else(|err| panic!("default scenario should parse: {err}"));
        assert_eq!(scenario.plugin_type.as_deref(), Some("MyPlugin"));
        assert!(scenario.cases.is_none());
        assert_eq!(
            scenario.actions,
            Some(vec![
                "join TestPlayer".to_owned(),
                "cmd TestPlayer /my_plugin".to_owned(),
                "assert_msg Hello, TestPlayer!".to_owned(),
                "tick 5".to_owned(),
                "quit TestPlayer".to_owned(),
            ])
        );
        assert!(!content.contains("[[cases]]"));
    }
}
