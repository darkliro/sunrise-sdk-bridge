use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use sunrise_mod_package::Manifest;

static NEXT_TEMP_SMOD: AtomicU64 = AtomicU64::new(0);

struct TempSmod {
    path: PathBuf,
}

impl TempSmod {
    fn new() -> Self {
        let unique = NEXT_TEMP_SMOD.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-sdk-bridge-pack-{}-{unique}.smod",
            std::process::id()
        ));
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(PathBuf::from(tmp));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSmod {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".tmp");
        let _ = std::fs::remove_file(PathBuf::from(tmp));
    }
}

#[test]
fn pack_smod_script_builds_bundle_with_manifest_and_lock() {
    let out = TempSmod::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("bash")
        .arg(root.join("scripts/pack-smod.sh"))
        .arg(root.join("templates/plugin-starter"))
        .arg(out.path())
        .current_dir(root)
        .output()
        .expect("run pack-smod.sh");
    assert!(
        output.status.success(),
        "pack-smod.sh failed: status={}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(out.path().is_file(), "packed .smod was not created");

    let file = std::fs::File::open(out.path()).expect("open packed .smod");
    let mut archive = zip::ZipArchive::new(file).expect("read .smod zip archive");
    let names: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
        .collect();
    for required in [
        "sunrise-mod.toml",
        "Cargo.toml",
        "Cargo.lock",
        "src/lib.rs",
        "LICENSE",
        "README.md",
        "sim.toml",
    ] {
        assert!(
            names.iter().any(|name| name == required),
            "missing {required} in {names:?}"
        );
    }
    assert!(
        names.iter().any(|name| {
            !name.contains('/')
                && name.starts_with("lib")
                && (name.ends_with(".so") || name.ends_with(".dylib") || name.ends_with(".dll"))
        }),
        "missing compiled cdylib in {names:?}"
    );

    let mut manifest_text = String::new();
    archive
        .by_name("sunrise-mod.toml")
        .expect("archived sunrise-mod.toml")
        .read_to_string(&mut manifest_text)
        .expect("read archived manifest");
    let manifest = Manifest::parse_detailed(&manifest_text).expect("archived manifest parses");
    assert_eq!(manifest.id, "plugin_starter");
    assert_eq!(manifest.api, "0.2");
}
