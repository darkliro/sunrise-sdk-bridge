//! Persistent config store seam for the bridge host.

use std::path::{Path, PathBuf};

use sunrise_plugin_sdk::config::{ConfigStore, ConfigValue, FileConfigStore, ScopedConfigStore};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};

pub const DEFAULT_DATA_DIR: &str = "plugins";

pub fn default_data_dir() -> PathBuf {
    PathBuf::from(DEFAULT_DATA_DIR)
}

fn normalized_data_dir(data_dir: &Path) -> PathBuf {
    if data_dir.as_os_str().is_empty() || data_dir.to_string_lossy().contains('\0') {
        default_data_dir()
    } else {
        data_dir.to_path_buf()
    }
}

pub fn create_config_store(data_dir: &Path) -> FileConfigStore {
    FileConfigStore::new(normalized_data_dir(data_dir))
}

/// File-backed config store rooted at the host plugin data directory.
#[derive(Clone, Debug)]
pub struct BridgeConfigStore {
    store: FileConfigStore,
}

impl BridgeConfigStore {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let root = normalized_data_dir(&data_dir.into());
        Self {
            store: create_config_store(&root),
        }
    }

    pub fn root(&self) -> &Path {
        self.store.root()
    }

    pub fn file_store(&self) -> &FileConfigStore {
        &self.store
    }

    pub fn scoped<'a>(&'a self, plugin: &'a str) -> ScopedConfigStore<'a> {
        ScopedConfigStore::new(&self.store, plugin)
    }

    pub fn scoped_for_plugin<'a>(&'a self, plugin: &'a str) -> SdkResult<ScopedConfigStore<'a>> {
        let invalid = plugin.is_empty()
            || plugin == "."
            || plugin == ".."
            || plugin.contains('\0')
            || plugin.contains('/')
            || plugin.contains('\\');
        if invalid {
            return Err(SdkError::ConfigError(format!(
                "invalid plugin config namespace: {plugin:?}"
            )));
        }
        Ok(self.scoped(plugin))
    }

    pub fn save_atomic(&self, path: &str, contents: &str) -> SdkResult<()> {
        self.store.save_raw(path, contents)
    }
}

impl ConfigStore for BridgeConfigStore {
    fn load_raw(&self, path: &str) -> SdkResult<Option<String>> {
        self.store.load_raw(path)
    }

    fn save_raw(&self, path: &str, contents: &str) -> SdkResult<()> {
        self.store.save_raw(path, contents)
    }

    fn exists(&self, path: &str) -> bool {
        self.store.exists(path)
    }

    fn delete(&self, path: &str) -> SdkResult<bool> {
        self.store.delete(path)
    }

    fn get_string(&self, path: &str) -> SdkResult<Option<String>> {
        self.store.get_string(path)
    }

    fn get_bool(&self, path: &str) -> SdkResult<Option<bool>> {
        self.store.get_bool(path)
    }

    fn get_i64(&self, path: &str) -> SdkResult<Option<i64>> {
        self.store.get_i64(path)
    }

    fn get_f64(&self, path: &str) -> SdkResult<Option<f64>> {
        self.store.get_f64(path)
    }

    fn set(&self, path: &str, value: ConfigValue) -> SdkResult<()> {
        self.store.set(path, value)
    }

    fn add_default(&self, path: &str, value: ConfigValue) -> SdkResult<bool> {
        self.store.add_default(path, value)
    }

    fn get_keys(&self, path: &str) -> SdkResult<Vec<String>> {
        self.store.get_keys(path)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sunrise-sdk-bridge-config-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp config dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn file_store_persists_across_reinstantiation() -> SdkResult<()> {
        let dir = TempDir::new("reload");
        let store = create_config_store(&dir.path);
        store.save_raw("settings/config.toml", "enabled = true\n")?;
        drop(store);

        let reopened = create_config_store(&dir.path);
        assert_eq!(
            reopened.load_raw("settings/config.toml")?.as_deref(),
            Some("enabled = true\n")
        );
        assert_eq!(reopened.get_bool("settings/flag.txt")?, None);
        reopened.set("settings/flag.txt", ConfigValue::Bool(true))?;
        assert_eq!(reopened.get_bool("settings/flag.txt")?, Some(true));
        Ok(())
    }

    #[test]
    fn bridge_store_roots_under_data_dir_and_scopes_plugin_paths() -> SdkResult<()> {
        let dir = TempDir::new("scope");
        let store = BridgeConfigStore::new(&dir.path);
        assert_eq!(store.root(), dir.path.as_path());

        let plugin = store.scoped_for_plugin("alpha")?;
        plugin.save_raw("config.toml", "value = 1\n")?;
        assert!(dir.path.join("alpha").join("config.toml").is_file());
        assert!(plugin.load_raw("../escape.toml").is_err());

        let reopened = BridgeConfigStore::new(&dir.path);
        let reopened_plugin = reopened.scoped_for_plugin("alpha")?;
        assert_eq!(
            reopened_plugin.load_raw("config.toml")?.as_deref(),
            Some("value = 1\n")
        );
        assert!(reopened.scoped_for_plugin("../escape").is_err());
        Ok(())
    }

    #[test]
    fn empty_data_dir_falls_back_to_default_root() {
        let store = create_config_store(Path::new(""));
        assert_eq!(store.root(), default_data_dir().as_path());
        let bridge = BridgeConfigStore::new(PathBuf::new());
        assert_eq!(bridge.root(), default_data_dir().as_path());
    }
}
