//! Permission provider seam for the bridge host.

use sunrise_plugin_sdk::permission::DenyAll;

pub(crate) fn new_permission_provider() -> DenyAll {
    DenyAll
}
