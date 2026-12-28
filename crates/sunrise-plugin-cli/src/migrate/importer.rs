use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::ledger::FileDigest;
use super::scan::{Diagnostic, ScanReport};

pub const BUILT_IN_IMPORTER_IDS: &[&str] = &[
    "luckperms",
    "essentialsx",
    "worldguard",
    "griefprevention",
    "coreprotect",
    "litebans",
];

pub struct ImporterContext<'a> {
    pub run_id: &'a str,
    pub source_root: &'a Path,
    pub stage_root: &'a Path,
    #[allow(dead_code)]
    pub scan: &'a ScanReport,
    pub db_url_env: Option<&'a str>,
    pub economy_provider: Option<&'a str>,
    pub currency_scale: Option<i64>,
    pub since_days: Option<i64>,
    pub resolve_legacy_userdata: bool,
    pub flag_map: Option<&'a Path>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlannedFile {
    pub path: String,
    pub estimated_bytes: u64,
    #[serde(default)]
    pub schema_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ImporterAnalysis {
    pub importer_id: String,
    pub version: String,
    #[serde(default)]
    pub schema: Option<String>,
    pub status: String,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub blockers: Vec<Diagnostic>,
    #[serde(default)]
    pub warnings: Vec<Diagnostic>,
    #[serde(default)]
    pub target_files: Vec<PlannedFile>,
    #[serde(default)]
    pub unsupported_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ImporterStageReport {
    pub importer_id: String,
    pub version: String,
    #[serde(default)]
    pub schema: Option<String>,
    pub status: String,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub outputs: Vec<FileDigest>,
    #[serde(default)]
    pub acknowledgements: Vec<String>,
    #[serde(default)]
    pub unsupported_flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportFailure {
    pub code: String,
    pub message: String,
}

impl ImportFailure {
    #[allow(dead_code)]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }

    pub fn into_diagnostic(self) -> Diagnostic {
        Diagnostic::new(&self.code, self.message)
    }
}

pub trait CertifiedImporter: Send + Sync {
    fn id(&self) -> &str;

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure>;

    fn stage(&self, ctx: &ImporterContext<'_>) -> Result<ImporterStageReport, ImportFailure>;
}

#[derive(Default)]
pub struct ImporterRegistry {
    importers: Vec<Box<dyn CertifiedImporter>>,
}

impl ImporterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(dead_code)]
    pub fn register(&mut self, importer: Box<dyn CertifiedImporter>) -> Result<(), String> {
        let id = importer.id().to_owned();
        if self.importers.iter().any(|existing| existing.id() == id) {
            return Err(format!("importer '{id}' is already registered"));
        }
        self.importers.push(importer);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&dyn CertifiedImporter> {
        self.importers
            .iter()
            .find(|importer| importer.id() == id)
            .map(|importer| importer.as_ref())
    }

    pub fn ids(&self) -> Vec<&str> {
        self.importers
            .iter()
            .map(|importer| importer.id())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::scan::Diagnostic;

    struct FakeImporter;

    impl CertifiedImporter for FakeImporter {
        fn id(&self) -> &str {
            "luckperms"
        }

        fn analyze(&self, ctx: &ImporterContext<'_>) -> Result<ImporterAnalysis, ImportFailure> {
            assert!(!ctx.run_id.is_empty());
            Ok(ImporterAnalysis {
                importer_id: self.id().to_owned(),
                version: self.version().to_owned(),
                schema: Some("fixture-schema".to_owned()),
                status: "planned".to_owned(),
                counts: BTreeMap::from([("groups".to_owned(), 3)]),
                blockers: vec![Diagnostic::new("E_TEST", "blocked")],
                warnings: Vec::new(),
                target_files: vec![PlannedFile {
                    path: "plugins/sunrise-perms/permissions.sqlite".to_owned(),
                    estimated_bytes: 128,
                    schema_version: Some("1".to_owned()),
                }],
                unsupported_flags: Vec::new(),
            })
        }

        fn stage(&self, _ctx: &ImporterContext<'_>) -> Result<ImporterStageReport, ImportFailure> {
            Ok(ImporterStageReport {
                importer_id: self.id().to_owned(),
                version: self.version().to_owned(),
                schema: Some("fixture-schema".to_owned()),
                status: "imported".to_owned(),
                counts: BTreeMap::from([("groups".to_owned(), 3)]),
                outputs: vec![FileDigest {
                    path: "plugins/sunrise-perms/permissions.sqlite".to_owned(),
                    sha256: format!("sha256:{}", "0".repeat(64)),
                    size: 128,
                }],
                acknowledgements: Vec::new(),
                unsupported_flags: Vec::new(),
            })
        }
    }

    #[test]
    fn registry_rejects_duplicates_and_returns_registered_importer() {
        let mut registry = ImporterRegistry::new();
        assert!(registry.get("luckperms").is_none());
        registry.register(Box::new(FakeImporter)).unwrap();
        assert_eq!(registry.ids(), vec!["luckperms"]);
        let importer = registry.get("luckperms").unwrap();
        assert_eq!(importer.id(), "luckperms");
        assert!(registry.register(Box::new(FakeImporter)).is_err());
        assert_eq!(BUILT_IN_IMPORTER_IDS.len(), 6);
    }
}
