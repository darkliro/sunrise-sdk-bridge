use std::path::Path;

use serde_yaml::Value;

use crate::contracts::{
    CommandDecl, ConfigField, ConfigSchema, ConfigValueKind, JavaFileModel, PermissionDecl,
    SqlColumn, SqlSchema, SqlTable, StructuredDiagnostic,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginYmlParsed {
    pub name: Option<String>,
    pub main: Option<String>,
    pub version: Option<String>,
    pub api_version: Option<String>,
    pub folia_supported: bool,
    pub depend: Vec<String>,
    pub softdepend: Vec<String>,
    pub libraries: Vec<String>,
    pub command_details: Vec<CommandDecl>,
    pub permission_details: Vec<PermissionDecl>,
    pub aliases: Vec<String>,
}

fn yaml_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn yaml_bool(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::String(s) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Sequence(items) => items.iter().filter_map(yaml_string).collect(),
        Value::String(s) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn push_unique(target: &mut Vec<String>, item: String) {
    if !target.contains(&item) {
        target.push(item);
    }
}

pub fn parse_plugin_yml(path: &Path, source: &str) -> Result<PluginYmlParsed, String> {
    let root: Value = serde_yaml::from_str(source)
        .map_err(|err| format!("{}: invalid plugin.yml: {err}", path.display()))?;
    let map = root
        .as_mapping()
        .ok_or_else(|| format!("{}: plugin.yml root must be a mapping", path.display()))?;

    let mut parsed = PluginYmlParsed {
        name: get(map, "name").and_then(yaml_string),
        main: get(map, "main").and_then(yaml_string),
        version: get(map, "version").and_then(yaml_string),
        api_version: get(map, "api-version").and_then(yaml_string),
        folia_supported: get(map, "folia-supported").is_some_and(yaml_bool),
        depend: get(map, "depend").map(string_list).unwrap_or_default(),
        softdepend: get(map, "softdepend").map(string_list).unwrap_or_default(),
        libraries: get(map, "libraries").map(string_list).unwrap_or_default(),
        ..PluginYmlParsed::default()
    };

    if let Some(value) = get(map, "aliases") {
        for alias in string_list(value) {
            push_unique(&mut parsed.aliases, alias);
        }
    }

    if let Some(Value::Mapping(commands)) = get(map, "commands") {
        for (key, value) in commands {
            let Some(name) = yaml_string(key) else {
                continue;
            };
            let detail = value.as_mapping();
            let aliases = detail
                .and_then(|d| get(d, "aliases"))
                .map(string_list)
                .unwrap_or_default();
            for alias in &aliases {
                push_unique(&mut parsed.aliases, alias.clone());
            }
            parsed.command_details.push(CommandDecl {
                name,
                description: detail
                    .and_then(|d| get(d, "description"))
                    .and_then(yaml_string),
                aliases,
                permission: detail
                    .and_then(|d| get(d, "permission"))
                    .and_then(yaml_string),
                permission_message: detail
                    .and_then(|d| get(d, "permission-message"))
                    .and_then(yaml_string),
                usage: detail.and_then(|d| get(d, "usage")).and_then(yaml_string),
            });
        }
    }

    if let Some(Value::Mapping(permissions)) = get(map, "permissions") {
        for (key, value) in permissions {
            let Some(node) = yaml_string(key) else {
                continue;
            };
            let detail = value.as_mapping();
            parsed.permission_details.push(PermissionDecl {
                node,
                description: detail
                    .and_then(|d| get(d, "description"))
                    .and_then(yaml_string),
                default: detail.and_then(|d| get(d, "default")).and_then(yaml_string),
            });
        }
    }

    Ok(parsed)
}

fn config_fields_from_mapping(
    map: &serde_yaml::Mapping,
    parent_path: &str,
    source_file: &str,
) -> Result<Vec<ConfigField>, String> {
    let mut fields = Vec::new();
    for (key, value) in map {
        let Some(key) = yaml_string(key) else {
            return Err(format!(
                "{source_file}: config key must be a scalar at {parent_path}"
            ));
        };
        let path = if parent_path.is_empty() {
            key.clone()
        } else {
            format!("{parent_path}.{key}")
        };
        fields.push(config_field_from_value(key, path, value, source_file)?);
    }
    Ok(fields)
}

fn config_field_from_value(
    key: String,
    path: String,
    value: &Value,
    source_file: &str,
) -> Result<ConfigField, String> {
    Ok(match value {
        Value::Mapping(map) => {
            let children = config_fields_from_mapping(map, &path, source_file)?;
            ConfigField {
                path,
                key,
                kind: ConfigValueKind::Table,
                default: None,
                children,
                required: false,
            }
        }
        Value::Sequence(items) => {
            let all_scalars = items.iter().all(|item| yaml_string(item).is_some());
            let default = if items.is_empty() {
                None
            } else {
                Some(
                    items
                        .iter()
                        .filter_map(yaml_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            };
            ConfigField {
                path,
                key,
                kind: if all_scalars {
                    ConfigValueKind::StringList
                } else {
                    ConfigValueKind::Any
                },
                required: false,
                default,
                children: Vec::new(),
            }
        }
        Value::Bool(b) => ConfigField {
            path,
            key,
            kind: ConfigValueKind::Boolean,
            default: Some(b.to_string()),
            children: Vec::new(),
            required: false,
        },
        Value::Number(n) => ConfigField {
            path,
            key,
            kind: if n.is_f64() {
                ConfigValueKind::Float
            } else {
                ConfigValueKind::Integer
            },
            default: Some(n.to_string()),
            children: Vec::new(),
            required: false,
        },
        Value::String(s) => ConfigField {
            path,
            key,
            kind: ConfigValueKind::String,
            default: Some(s.clone()),
            children: Vec::new(),
            required: false,
        },
        Value::Null => ConfigField {
            path,
            key,
            kind: ConfigValueKind::Any,
            default: None,
            children: Vec::new(),
            required: true,
        },
        Value::Tagged(tagged) => config_field_from_value(key, path, &tagged.value, source_file)?,
    })
}

pub fn parse_config_schema(source_file: &str, source: &str) -> Result<ConfigSchema, String> {
    let root: Value = serde_yaml::from_str(source)
        .map_err(|err| format!("{source_file}: invalid config.yml: {err}"))?;
    let map = root
        .as_mapping()
        .ok_or_else(|| format!("{source_file}: config.yml root must be a mapping"))?;
    let fields = config_fields_from_mapping(map, "", source_file)?;
    Ok(ConfigSchema {
        source_file: source_file.to_owned(),
        fields,
    })
}

fn starts_with_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack[..needle.len()]
            .iter()
            .zip(needle)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn find_keyword(sql: &str, from: usize, keyword: &str) -> Option<usize> {
    let bytes = sql.as_bytes();
    let needle = keyword.as_bytes();
    let mut i = from;
    while i + needle.len() <= bytes.len() {
        if starts_with_ci(&bytes[i..], needle) {
            let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let next = i + needle.len();
            let next_ok = next >= bytes.len() || !is_ident_byte(bytes[next]);
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn keyword_at(bytes: &[u8], i: usize, keyword: &str) -> bool {
    let needle = keyword.as_bytes();
    if i + needle.len() > bytes.len() || !starts_with_ci(&bytes[i..], needle) {
        return false;
    }
    let next = i + needle.len();
    next >= bytes.len() || !is_ident_byte(bytes[next])
}

fn strip_identifier(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'`' && last == b'`')
            || (first == b'"' && last == b'"')
            || (first == b'[' && last == b']')
        {
            return trimmed[1..trimmed.len() - 1].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

fn read_identifier(sql: &str, i: usize) -> Option<(String, usize)> {
    let bytes = sql.as_bytes();
    if i >= bytes.len() {
        return None;
    }
    let first = bytes[i];
    if first == b'`' || first == b'"' || first == b'\'' || first == b'[' {
        let close = if first == b'[' { b']' } else { first };
        let mut j = i + 1;
        while j < bytes.len() && bytes[j] != close {
            j += 1;
        }
        if j >= bytes.len() {
            return None;
        }
        return Some((strip_identifier(&sql[i..=j]), j + 1));
    }
    let mut j = i;
    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'(' && bytes[j] != b','
    {
        j += 1;
    }
    if j == i {
        return None;
    }
    Some((sql[i..j].to_owned(), j))
}

fn find_close_paren(sql: &str, open: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' | b'`' => quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn split_top_level_commas(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' | b'`' => quote = Some(b),
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    parts.push(&sql[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(&sql[start..]);
    parts
}

fn find_constraint_keyword(text: &str) -> Option<(usize, &'static str)> {
    const KEYWORDS: &[&str] = &[
        "primary",
        "not",
        "null",
        "default",
        "unique",
        "check",
        "references",
        "collate",
        "autoincrement",
        "generated",
        "constraint",
    ];
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => {
                quote = Some(b);
                i += 1;
                continue;
            }
            b'(' => {
                depth += 1;
                i += 1;
                continue;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0 && is_ident_byte(b) && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            for keyword in KEYWORDS {
                if keyword_at(bytes, i, keyword) {
                    return Some((i, keyword));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_default_value(text: &str, start: usize) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, start);
    if i >= bytes.len() {
        return None;
    }
    let first = bytes[i];
    if first == b'\'' || first == b'"' {
        let quote = first;
        let begin = i + 1;
        i += 1;
        while i < bytes.len() {
            if bytes[i] == quote {
                if i + 1 < bytes.len() && bytes[i + 1] == quote {
                    i += 2;
                    continue;
                }
                let raw = &text[begin..i];
                return Some(raw.replace(
                    &format!("{}{}", quote as char, quote as char),
                    &(quote as char).to_string(),
                ));
            }
            i += 1;
        }
        return Some(text[begin..].trim().to_owned());
    }
    if first == b'(' {
        let mut depth = 0usize;
        let begin = i;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(text[begin..=i].trim().to_owned());
                    }
                }
                _ => {}
            }
            i += 1;
        }
        return Some(text[begin..].trim().to_owned());
    }
    let begin = i;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b',' {
        i += 1;
    }
    Some(text[begin..i].trim().to_owned())
}

fn parse_column(column: &str) -> Result<SqlColumn, String> {
    let trimmed = column.trim();
    let (name, next) = read_identifier(trimmed, 0)
        .ok_or_else(|| format!("invalid column definition: {trimmed}"))?;
    if name.is_empty() {
        return Err(format!("missing column name in: {trimmed}"));
    }
    let rest = &trimmed[next..];
    let (type_end, _) = find_constraint_keyword(rest).unwrap_or((rest.len(), ""));
    let sql_type = rest[..type_end].trim().to_owned();
    let constraints = &rest[type_end..];
    let lower = constraints.to_ascii_lowercase();
    let primary_key =
        find_keyword(&lower, 0, "primary").is_some() && find_keyword(&lower, 0, "key").is_some();
    let not_null = find_keyword(&lower, 0, "not").is_some_and(|idx| {
        let after = skip_ws(lower.as_bytes(), idx + 3);
        keyword_at(lower.as_bytes(), after, "null")
    });
    let default = find_keyword(&lower, 0, "default").and_then(|idx| {
        parse_default_value(constraints, idx + "default".len()).filter(|value| !value.is_empty())
    });
    Ok(SqlColumn {
        name,
        sql_type,
        nullable: !(not_null || primary_key),
        primary_key,
        default,
    })
}

fn parse_create_table(sql: &str, start: usize) -> Result<(SqlTable, usize), String> {
    let bytes = sql.as_bytes();
    let mut i = skip_ws(bytes, start + "create".len());
    if !keyword_at(bytes, i, "table") {
        return Err("expected TABLE after CREATE".to_owned());
    }
    i = skip_ws(bytes, i + "table".len());

    if keyword_at(bytes, i, "if") {
        let after_if = skip_ws(bytes, i + 2);
        if !keyword_at(bytes, after_if, "not") {
            return Err("expected NOT after IF in CREATE TABLE".to_owned());
        }
        let after_not = skip_ws(bytes, after_if + 3);
        if !keyword_at(bytes, after_not, "exists") {
            return Err("expected EXISTS after IF NOT in CREATE TABLE".to_owned());
        }
        i = skip_ws(bytes, after_not + 6);
    }

    let (name, next) =
        read_identifier(sql, i).ok_or_else(|| "missing table name in CREATE TABLE".to_owned())?;
    if name.is_empty() {
        return Err("missing table name in CREATE TABLE".to_owned());
    }
    i = skip_ws(bytes, next);
    if i >= bytes.len() || bytes[i] != b'(' {
        return Err(format!("expected '(' after table name {name}"));
    }
    let close =
        find_close_paren(sql, i).ok_or_else(|| format!("unclosed column list for table {name}"))?;
    let inner = &sql[i + 1..close];
    let mut columns = Vec::new();
    for part in split_top_level_commas(inner) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let first_word = lower
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches('(');
        let is_table_constraint = match first_word {
            "constraint" | "unique" | "check" | "foreign" => true,
            "primary" => lower.contains("key"),
            _ => false,
        };
        if is_table_constraint {
            continue;
        }
        columns.push(parse_column(trimmed)?);
    }
    if columns.is_empty() {
        return Err(format!("table {name} has no columns"));
    }
    let create_sql = sql[start..=close].trim().to_owned();
    Ok((
        SqlTable {
            name,
            columns,
            create_sql,
        },
        close + 1,
    ))
}

pub fn extract_sql_schema(
    files: &[JavaFileModel],
) -> Result<Option<SqlSchema>, Vec<StructuredDiagnostic>> {
    let mut tables = Vec::new();
    let mut diagnostics = Vec::new();
    for file in files {
        for literal in &file.string_literals {
            let sql = literal.value.as_str();
            let mut from = 0usize;
            while let Some(rel) = find_keyword(sql, from, "create") {
                let start = rel;
                let after_create = skip_ws(sql.as_bytes(), start + "create".len());
                if !keyword_at(sql.as_bytes(), after_create, "table") {
                    from = start + "create".len();
                    continue;
                }
                match parse_create_table(sql, start) {
                    Ok((table, end)) => {
                        tables.push(table);
                        from = end;
                    }
                    Err(message) => {
                        diagnostics.push(StructuredDiagnostic {
                            level: "error".to_owned(),
                            code: Some("sql.ddl_parse".to_owned()),
                            file: Some(file.path.clone()),
                            line: Some(literal.line),
                            column: None,
                            message,
                            hint: Some(
                                "Use a complete SQLite CREATE TABLE statement in the saved DDL string."
                                    .to_owned(),
                            ),
                        });
                        from = after_create + "table".len();
                    }
                }
            }
        }
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    if tables.is_empty() {
        Ok(None)
    } else {
        Ok(Some(SqlSchema { tables }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::JavaStringLiteral;
    use std::path::PathBuf;

    fn java_file(path: &str, literals: &[&str]) -> JavaFileModel {
        JavaFileModel {
            path: path.to_owned(),
            package: Some("com.example".to_owned()),
            imports: Vec::new(),
            types: Vec::new(),
            string_literals: literals
                .iter()
                .enumerate()
                .map(|(idx, value)| JavaStringLiteral {
                    value: (*value).to_owned(),
                    line: idx as u32 + 1,
                })
                .collect(),
        }
    }

    #[test]
    fn parses_plugin_yml_fields_and_details() {
        let source = r#"
name: ExamplePlugin
main: com.example.ExamplePlugin
version: 1.2.3
api-version: '1.21'
folia-supported: true
depend: [SunriseCore, WorldEdit]
softdepend: Economy
libraries:
  - com.example:helper:1.0
aliases:
  - ex
commands:
  hello:
    description: Greets a player
    aliases: [hi, hey]
    permission: example.hello
    permission-message: No permission
    usage: /hello [name]
  ping:
    description: Pings the player
permissions:
  example.hello:
    description: Allows greeting
    default: true
  example.admin:
    description: Admin access
    default: op
"#;
        let parsed =
            parse_plugin_yml(&PathBuf::from("plugin.yml"), source).expect("valid plugin.yml");
        assert_eq!(parsed.name.as_deref(), Some("ExamplePlugin"));
        assert_eq!(parsed.main.as_deref(), Some("com.example.ExamplePlugin"));
        assert_eq!(parsed.version.as_deref(), Some("1.2.3"));
        assert_eq!(parsed.api_version.as_deref(), Some("1.21"));
        assert!(parsed.folia_supported);
        assert_eq!(parsed.depend, vec!["SunriseCore", "WorldEdit"]);
        assert_eq!(parsed.softdepend, vec!["Economy"]);
        assert_eq!(parsed.libraries, vec!["com.example:helper:1.0"]);
        assert_eq!(parsed.aliases, vec!["ex", "hi", "hey"]);
        assert_eq!(parsed.command_details.len(), 2);
        let hello = &parsed.command_details[0];
        assert_eq!(hello.name, "hello");
        assert_eq!(hello.description.as_deref(), Some("Greets a player"));
        assert_eq!(hello.aliases, vec!["hi", "hey"]);
        assert_eq!(hello.permission.as_deref(), Some("example.hello"));
        assert_eq!(hello.permission_message.as_deref(), Some("No permission"));
        assert_eq!(hello.usage.as_deref(), Some("/hello [name]"));
        assert_eq!(parsed.permission_details.len(), 2);
        assert_eq!(parsed.permission_details[0].node, "example.hello");
        assert_eq!(
            parsed.permission_details[0].description.as_deref(),
            Some("Allows greeting")
        );
        assert_eq!(
            parsed.permission_details[0].default.as_deref(),
            Some("true")
        );
        assert_eq!(parsed.permission_details[1].default.as_deref(), Some("op"));
    }

    #[test]
    fn plugin_yml_rejects_non_mapping_root() {
        let err = parse_plugin_yml(&PathBuf::from("plugin.yml"), "- not\n- a map\n")
            .expect_err("sequence root must fail");
        assert!(err.contains("plugin.yml"), "{err}");
    }

    #[test]
    fn parses_config_schema_with_nested_tables() {
        let source = r#"
enabled: true
max-players: 42
tax-rate: 1.5
motd: Welcome
greetings:
  - hi
  - hello
database:
  host: localhost
  port: 3306
  credentials:
    user: admin
    password: secret
"#;
        let schema = parse_config_schema("config.yml", source).expect("valid config");
        assert_eq!(schema.source_file, "config.yml");
        assert_eq!(schema.fields.len(), 6);
        assert_eq!(schema.fields[0].path, "enabled");
        assert_eq!(schema.fields[0].kind, ConfigValueKind::Boolean);
        assert_eq!(schema.fields[0].default.as_deref(), Some("true"));
        assert_eq!(schema.fields[1].kind, ConfigValueKind::Integer);
        assert_eq!(schema.fields[1].default.as_deref(), Some("42"));
        assert_eq!(schema.fields[2].kind, ConfigValueKind::Float);
        assert_eq!(schema.fields[2].default.as_deref(), Some("1.5"));
        assert_eq!(schema.fields[3].kind, ConfigValueKind::String);
        assert_eq!(schema.fields[3].default.as_deref(), Some("Welcome"));
        assert_eq!(schema.fields[4].kind, ConfigValueKind::StringList);
        assert_eq!(schema.fields[4].default.as_deref(), Some("hi, hello"));

        let database = &schema.fields[5];
        assert_eq!(database.path, "database");
        assert_eq!(database.kind, ConfigValueKind::Table);
        assert_eq!(database.children.len(), 3);
        assert_eq!(database.children[0].path, "database.host");
        assert_eq!(database.children[1].path, "database.port");
        let credentials = &database.children[2];
        assert_eq!(credentials.kind, ConfigValueKind::Table);
        assert_eq!(credentials.children[0].path, "database.credentials.user");
        assert_eq!(credentials.children[1].key, "password");
        assert_eq!(credentials.children[1].default.as_deref(), Some("secret"));
    }

    #[test]
    fn extracts_sqlite_create_table_ddl() {
        let file = java_file(
            "src/main/java/com/example/Storage.java",
            &[
                "SELECT 1",
                "CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY, name VARCHAR(64) NOT NULL, note TEXT DEFAULT 'none', score REAL, created_at TEXT DEFAULT CURRENT_TIMESTAMP, active BOOLEAN DEFAULT 1)",
                "CREATE TABLE `logs` (log_id INTEGER, message TEXT NOT NULL, PRIMARY KEY (log_id))",
            ],
        );
        let schema = extract_sql_schema(&[file])
            .expect("valid ddl")
            .expect("schema present");
        assert_eq!(schema.tables.len(), 2);

        let users = &schema.tables[0];
        assert_eq!(users.name, "users");
        assert!(
            users
                .create_sql
                .starts_with("CREATE TABLE IF NOT EXISTS users (")
        );
        assert_eq!(users.columns.len(), 6);
        assert_eq!(users.columns[0].name, "id");
        assert_eq!(users.columns[0].sql_type, "INTEGER");
        assert!(users.columns[0].primary_key);
        assert!(!users.columns[0].nullable);
        assert_eq!(users.columns[1].sql_type, "VARCHAR(64)");
        assert!(!users.columns[1].nullable);
        assert_eq!(users.columns[2].default.as_deref(), Some("none"));
        assert!(users.columns[2].nullable);
        assert_eq!(users.columns[3].sql_type, "REAL");
        assert_eq!(
            users.columns[4].default.as_deref(),
            Some("CURRENT_TIMESTAMP")
        );
        assert_eq!(users.columns[5].name, "active");
        assert_eq!(users.columns[5].sql_type, "BOOLEAN");
        assert_eq!(users.columns[5].default.as_deref(), Some("1"));
        assert!(users.columns[5].nullable);

        let logs = &schema.tables[1];
        assert_eq!(logs.name, "logs");
        assert_eq!(logs.columns.len(), 2);
        assert!(logs.columns[1].default.is_none());
    }

    #[test]
    fn sql_extraction_returns_none_without_ddl_and_errors_on_bad_ddl() {
        let no_ddl = java_file("A.java", &["SELECT * FROM users"]);
        assert_eq!(extract_sql_schema(&[no_ddl]).expect("no error"), None);

        let broken = java_file("B.java", &["CREATE TABLE bad (id INTEGER"]);
        let diagnostics = extract_sql_schema(&[broken]).expect_err("must report diagnostic");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].level, "error");
        assert_eq!(diagnostics[0].code.as_deref(), Some("sql.ddl_parse"));
        assert_eq!(diagnostics[0].file.as_deref(), Some("B.java"));
        assert_eq!(diagnostics[0].line, Some(1));
    }
}
