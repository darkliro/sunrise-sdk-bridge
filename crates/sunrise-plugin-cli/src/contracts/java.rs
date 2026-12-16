//! Shared Java and migration contracts for the Sunrise Agent Toolkit.

use serde::{Deserialize, Serialize};

use super::platform::{StructuredDiagnostic, TargetStatus, TargetSummary};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaLocation {
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaImport {
    pub path: String,
    pub is_static: bool,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JavaTypeKind {
    Class,
    Interface,
    Enum,
    Record,
    Annotation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaAnnotationArg {
    pub name: Option<String>,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaAnnotation {
    pub name: String,
    pub arguments: Vec<JavaAnnotationArg>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaParam {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaFieldModel {
    pub name: String,
    pub ty: String,
    pub annotations: Vec<JavaAnnotation>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaMethodModel {
    pub name: String,
    pub params: Vec<JavaParam>,
    pub return_type: Option<String>,
    pub annotations: Vec<JavaAnnotation>,
    pub line: u32,
    pub body_start_line: u32,
    pub body_end_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaTypeModel {
    pub name: String,
    pub kind: JavaTypeKind,
    pub annotations: Vec<JavaAnnotation>,
    pub extends: Vec<String>,
    pub implements: Vec<String>,
    pub fields: Vec<JavaFieldModel>,
    pub methods: Vec<JavaMethodModel>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaStringLiteral {
    pub value: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaFileModel {
    pub path: String,
    pub package: Option<String>,
    pub imports: Vec<JavaImport>,
    pub types: Vec<JavaTypeModel>,
    pub string_literals: Vec<JavaStringLiteral>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventHandlerSpec {
    pub event_type: String,
    pub method_name: String,
    pub priority: String,
    pub ignore_cancelled: bool,
    pub file: String,
    pub line: u32,
    pub sdk_event: Option<String>,
    pub supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDecl {
    pub name: String,
    pub description: Option<String>,
    pub aliases: Vec<String>,
    pub permission: Option<String>,
    pub permission_message: Option<String>,
    pub usage: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecl {
    pub node: String,
    pub description: Option<String>,
    pub default: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValueKind {
    String,
    Integer,
    Float,
    Boolean,
    StringList,
    Table,
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigField {
    pub path: String,
    pub key: String,
    pub kind: ConfigValueKind,
    pub default: Option<String>,
    pub children: Vec<ConfigField>,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSchema {
    pub source_file: String,
    pub fields: Vec<ConfigField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlColumn {
    pub name: String,
    pub sql_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlTable {
    pub name: String,
    pub columns: Vec<SqlColumn>,
    pub create_sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlSchema {
    pub tables: Vec<SqlTable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct JavaProjectStructure {
    pub package: Option<String>,
    pub imports: Vec<JavaImport>,
    pub types: Vec<JavaTypeModel>,
    pub event_handlers: Vec<EventHandlerSpec>,
    pub config: Option<ConfigSchema>,
    pub sql: Option<SqlSchema>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaApiFinding {
    pub java_api: String,
    pub sunrise_equivalent: String,
    pub live_status: TargetStatus,
    pub bridge_status: TargetStatus,
    pub occurrences: usize,
    pub total_occurrences: usize,
    pub locations: Vec<JavaLocation>,
    pub location_limit: usize,
    pub locations_truncated: bool,
    pub omitted_locations: usize,
    pub note: String,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct JavaAuditSummary {
    pub live: TargetSummary,
    pub bridge: TargetSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationPhase {
    pub order: usize,
    pub title: String,
    pub description: String,
    pub actions: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MigrationPlan {
    pub complexity: String,
    pub blockers: Vec<String>,
    pub recommended_capabilities: Vec<String>,
    pub phases: Vec<MigrationPhase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaAuditReport {
    pub schema_version: u32,
    pub plugin_name: Option<String>,
    pub main_class: Option<String>,
    pub version: Option<String>,
    pub api_version: Option<String>,
    pub folia_supported: bool,
    pub depend: Vec<String>,
    pub softdepend: Vec<String>,
    pub libraries: Vec<String>,
    pub commands: Vec<String>,
    pub permissions: Vec<String>,
    pub aliases: Vec<String>,
    pub command_details: Vec<CommandDecl>,
    pub permission_details: Vec<PermissionDecl>,
    pub structure: JavaProjectStructure,
    pub build_system: Option<String>,
    pub submodules: Vec<String>,
    pub java_files_scanned: usize,
    pub parse_diagnostics: Vec<StructuredDiagnostic>,
    pub findings: Vec<JavaApiFinding>,
    pub summary: JavaAuditSummary,
    pub migration_plan: MigrationPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationSpec {
    pub plugin_name: String,
    pub main_class: Option<String>,
    pub commands: Vec<CommandDecl>,
    pub permissions: Vec<PermissionDecl>,
    pub event_handlers: Vec<EventHandlerSpec>,
    pub config: Option<ConfigSchema>,
    pub sql: Option<SqlSchema>,
    pub capabilities: Vec<String>,
    pub findings: Vec<JavaApiFinding>,
}
