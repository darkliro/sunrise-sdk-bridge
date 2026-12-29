//! Shared platform contracts for the Sunrise Agent Toolkit.

use serde::{Deserialize, Serialize};

pub const CLI_VERSION: &str = "0.9.3";
pub const SDK_TAG: &str = "v8.2.0";
pub const LAUNCHER_API: &str = "0.2";
pub const NATIVE_GAME: &str = "26.3";
pub const NATIVE_SUNRISE: &str = "2e72a24a7af396ec5b283b727dcf5942c5398c6c";
pub const MAX_LOCATIONS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredDiagnostic {
    pub level: String,
    pub code: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetStatus {
    Supported,
    Recipe,
    BridgeGap,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TargetSummary {
    pub supported: usize,
    pub recipe: usize,
    pub bridge_gap: usize,
    pub unsupported: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherReport {
    pub checks: Vec<LauncherCheck>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

impl LauncherReport {
    pub fn ok(&self) -> bool {
        self.errors().is_empty()
    }

    pub fn errors(&self) -> Vec<String> {
        let mut errors = self
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| format!("{}: {}", check.name, check.detail))
            .collect::<Vec<_>>();
        errors.extend(
            self.diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.level == "error")
                .map(|diagnostic| diagnostic.message.clone()),
        );
        errors
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustAnalysisReport {
    pub files_analyzed: usize,
    pub forbid_unsafe_in_lib: bool,
    pub unsafe_findings: usize,
    pub lifecycle_findings: usize,
    pub blocking_findings: usize,
    pub perf_findings: usize,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

impl RustAnalysisReport {
    pub fn is_clean(&self) -> bool {
        self.unsafe_findings == 0
            && self.lifecycle_findings == 0
            && self.blocking_findings == 0
            && self.perf_findings == 0
            && !self
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.level == "error")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScaffoldVariant {
    Minimal,
    #[default]
    Standard,
    Storage,
}

impl ScaffoldVariant {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Standard => "standard",
            Self::Storage => "storage",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Ok(Self::Minimal),
            "standard" => Ok(Self::Standard),
            "storage" => Ok(Self::Storage),
            other => Err(format!(
                "unknown scaffold variant '{other}'; valid variants: minimal, standard, storage"
            )),
        }
    }
}

impl std::str::FromStr for ScaffoldVariant {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl std::fmt::Display for ScaffoldVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaffoldResult {
    pub name: String,
    pub directory: String,
    pub capabilities: Vec<String>,
    pub variant: ScaffoldVariant,
    pub files: Vec<String>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CodegenOutput {
    pub files: Vec<GeneratedFile>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmodArchiveReport {
    pub path: String,
    pub entries: Vec<String>,
    pub checks: Vec<LauncherCheck>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub player: String,
    pub command: String,
    pub ok: bool,
    pub result: String,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermExpectation {
    True,
    False,
    Undefined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Join(String),
    Quit(String),
    Tick(u64),
    Reload,
    CrashRestart,
    Command {
        player: String,
        command: String,
    },
    ConsoleCommand(String),
    Op(String),
    GrantPerm {
        player: String,
        permission: String,
    },
    DenyPerm {
        player: String,
        permission: String,
    },
    AssertPerm {
        player: String,
        permission: String,
        expected: PermExpectation,
    },
    Teleport {
        player: String,
        x: f64,
        y: f64,
        z: f64,
        world: String,
    },
    Place {
        player: String,
        x: i32,
        y: i32,
        z: i32,
        material: String,
        world: String,
    },
    Break {
        player: String,
        x: i32,
        y: i32,
        z: i32,
        world: String,
    },
    AssertBlock {
        x: i32,
        y: i32,
        z: i32,
        material: String,
        world: String,
    },
    SpawnEntity {
        x: f64,
        y: f64,
        z: f64,
        entity_type: String,
        world: String,
    },
    OpenContainer {
        player: String,
        x: i32,
        y: i32,
        z: i32,
        kind: String,
        world: String,
    },
    GiveItem {
        player: String,
        material: String,
        count: u32,
    },
    AssertInventory {
        player: String,
        material: String,
        count: u32,
    },
    AssertEntityCount {
        entity_type: String,
        count: u32,
        world: String,
    },
    AssertMessage(String),
    AssertNoMessage(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimErrorFrame {
    pub case: String,
    pub action_index: usize,
    pub action: String,
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SimCaseResult {
    pub name: String,
    pub enabled: bool,
    pub disabled: bool,
    pub actions_executed: usize,
    pub ticks_advanced: u64,
    pub command_results: Vec<CommandOutcome>,
    pub errors: Vec<String>,
    pub error_frames: Vec<SimErrorFrame>,
    pub bridge_strict_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SimResult {
    pub enabled: bool,
    pub disabled: bool,
    pub actions_executed: usize,
    pub ticks_advanced: u64,
    pub command_results: Vec<CommandOutcome>,
    pub errors: Vec<String>,
    pub error_frames: Vec<SimErrorFrame>,
    pub bridge_strict_mode: bool,
    pub cases: Vec<SimCaseResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimCase {
    pub name: String,
    pub actions: Vec<String>,
    pub host: Option<String>,
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HarnessSpec<'a> {
    pub crate_ident: &'a str,
    pub struct_name: &'a str,
    pub case_name: &'a str,
    pub actions: &'a [Action],
    pub bridge_strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceContractDecl {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceGraphNode {
    pub id: String,
    pub directory: String,
    pub depends: Vec<String>,
    pub soft_depends: Vec<String>,
    pub provides: Vec<ServiceContractDecl>,
    pub requires: Vec<ServiceContractDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceGraphCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceGraphReport {
    pub path: String,
    pub ok: bool,
    pub plugins: Vec<ServiceGraphNode>,
    pub checks: Vec<ServiceGraphCheck>,
    pub load_order: Option<Vec<String>>,
    pub diagnostics: Vec<StructuredDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceCheck {
    pub id: String,
    pub category: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConformanceSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceReport {
    pub path: String,
    pub plugin_name: String,
    pub plugin_version: String,
    pub api_version: String,
    pub host: String,
    pub ok: bool,
    pub checks: Vec<ConformanceCheck>,
    pub summary: ConformanceSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevCommandReport {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevCycleReport {
    pub cycle: usize,
    pub changed_files: Vec<String>,
    pub ok: bool,
    pub cargo: DevCommandReport,
    pub graph_ok: bool,
    pub diagnostics: Vec<StructuredDiagnostic>,
    pub reload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevReport {
    pub path: String,
    pub once: bool,
    pub ok: bool,
    pub cycles: Vec<DevCycleReport>,
}
