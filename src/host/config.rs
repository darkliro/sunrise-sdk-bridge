//! Config store seam for the bridge host.

use std::path::PathBuf;

use sunrise_plugin_sdk::config::MemoryConfigStore;

pub(crate) fn new_config_store() -> MemoryConfigStore {
    MemoryConfigStore::new()
}

pub(crate) fn default_data_dir() -> PathBuf {
    PathBuf::from("plugins")
}
