//! Port-slicing contracts for the Sunrise Agent Toolkit.

use serde::{Deserialize, Serialize};

use super::platform::StructuredDiagnostic;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortSliceKind {
    ScheduledTask,
    Command,
    EventHandler,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortTarget {
    pub java_api: String,
    pub sunrise_target: String,
    pub capability: Option<String>,
    pub host_trait: Option<String>,
    pub owner_method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSlice {
    pub id: String,
    pub order: usize,
    pub kind: PortSliceKind,
    pub name: String,
    pub source_file: String,
    pub source_class: Option<String>,
    pub method_signature: Option<String>,
    pub body_start_line: u32,
    pub body_end_line: u32,
    pub source: String,
    pub imports: Vec<String>,
    pub config_keys: Vec<String>,
    pub sql_tables: Vec<String>,
    pub permissions: Vec<String>,
    pub sdk_targets: Vec<PortTarget>,
    pub depends_on: Vec<String>,
    pub target_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSliceReport {
    pub schema_version: u32,
    pub plugin_name: Option<String>,
    pub main_class: Option<String>,
    pub java_dir: String,
    pub total_slices: usize,
    pub slices: Vec<PortSlice>,
    pub diagnostics: Vec<StructuredDiagnostic>,
    pub written_files: Vec<String>,
}
