#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::Value;
use zip::write::SimpleFileOptions;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-migrate-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap_or_else(|err| panic!("create temp dir: {err}"));
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|err| panic!("mkdir {}: {err}", parent.display()));
    }
    fs::write(path, content).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
}

fn write_jar(path: &Path, plugin_name: &str, version: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file =
        File::create(path).unwrap_or_else(|err| panic!("create jar {}: {err}", path.display()));
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    zip.start_file("plugin.yml", options).unwrap();
    let yaml = format!(
        "name: {plugin_name}\nversion: {version}\nmain: com.example.{}.Main\napi-version: 1.20\n",
        plugin_name.replace(['-', ' '], "")
    );
    zip.write_all(yaml.as_bytes()).unwrap();
    zip.start_file("com/example/Main.class", options).unwrap();
    zip.write_all(b"\xca\xfe\xba\xbe").unwrap();
    zip.finish().unwrap();
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(CLI)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn {CLI} {args:?}: {err}"))
}

fn stdout_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON stdout {stdout:?}: {err}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn run_json(args: &[&str]) -> (Output, Value) {
    let output = run_cli(args);
    let json = stdout_json(&output);
    (output, json)
}

fn s(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, (u64, u64, Vec<u8>)> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, u64, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|dur| dur.as_nanos() as u64)
                    .unwrap_or(0);
                out.insert(rel, (mtime, meta.len(), fs::read(&path).unwrap()));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

fn write_level_dat(path: &Path, data_version: i32) {
    let mut nbt = Vec::new();
    nbt.push(10u8);
    nbt.extend_from_slice(&0u16.to_be_bytes());
    nbt.push(3u8);
    nbt.extend_from_slice(&(b"DataVersion".len() as u16).to_be_bytes());
    nbt.extend_from_slice(b"DataVersion");
    nbt.extend_from_slice(&data_version.to_be_bytes());
    nbt.push(0u8);
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&nbt).unwrap();
    write_file(path, &encoder.finish().unwrap());
}

fn base_fixture(root: &Path, online_mode: bool) {
    write_file(
        &root.join("server.properties"),
        format!(
            "motd=Sunrise test server\nserver-port=25565\nonline-mode={online_mode}\nlevel-name=world\nmax-players=37\ndifficulty=normal\nview-distance=8\n"
        )
        .as_bytes(),
    );
    write_file(
        &root.join("ops.json"),
        b"[{\"uuid\":\"00000000-0000-0000-0000-000000000001\",\"name\":\"Admin\",\"level\":4}]",
    );
    write_file(&root.join("whitelist.json"), b"[]");
    write_file(&root.join("usercache.json"), b"[]");
    write_file(&root.join("banned-players.json"), b"[]");
    write_file(&root.join("banned-ips.json"), b"[]");
    write_level_dat(&root.join("world/level.dat"), 4671);
    write_file(&root.join("world/region/r.0.0.mca"), b"region-bytes");
    write_file(&root.join("world/session.lock"), b"lock");
    write_file(&root.join("bukkit.yml"), b"settings:\n  allow-end: true\n");
    write_file(
        &root.join("spigot.yml"),
        b"settings:\n  bungeecord: false\n",
    );
    write_file(
        &root.join("config/paper-global.yml"),
        b"proxies:\n  velocity:\n    enabled: false\n    online-mode: true\n",
    );
}

fn certified_data_fixture(root: &Path) {
    write_file(
        &root.join("plugins/LuckPerms/config.yml"),
        b"storage-method: yaml\n",
    );
    write_file(
        &root.join("plugins/LuckPerms/yaml-storage/groups/default.yml"),
        b"name: default\nweight: 0\npermissions:\n- essentials.help\n",
    );
    write_file(
        &root.join("plugins/LuckPerms/yaml-storage/users/00000000-0000-0000-0000-000000000010.yml"),
        b"uuid: 00000000-0000-0000-0000-000000000010\nname: Player001\nprimary-group: default\n",
    );
    write_file(
        &root.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$$'\n",
    );
    write_file(
        &root.join("plugins/Essentials/userdata/00000000-0000-0000-0000-000000000010.yml"),
        b"last-account-name: Player001\n",
    );
    write_file(
        &root.join("plugins/WorldGuard/worlds/world/regions.yml"),
        b"regions: {}\n",
    );
    write_file(
        &root.join("plugins/GriefPreventionData/ClaimData/0.yml"),
        b"id: 0\nowner: 00000000-0000-0000-0000-000000000001\nworld: world\nlesserBoundaryCorner: {x: 0, y: 0, z: 0}\ngreaterBoundaryCorner: {x: 10, y: 64, z: 10}\nclaimType: 3d\n",
    );
    let coreprotect_db = root.join("plugins/CoreProtect/database.db");
    fs::create_dir_all(coreprotect_db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&coreprotect_db).unwrap();
    conn.execute_batch(include_str!(
        "../src/migrate/fixtures/coreprotect/22.4/typical/schema.sql"
    ))
    .unwrap();
    conn.execute_batch("INSERT INTO co_version (version) VALUES (22);")
        .unwrap();
    let litebans_db = root.join("plugins/LiteBans/litebans.db");
    fs::create_dir_all(litebans_db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&litebans_db).unwrap();
    conn.execute_batch(include_str!(
        "../src/migrate/fixtures/litebans/2.0/typical/schema.sql"
    ))
    .unwrap();
    conn.execute_batch(include_str!(
        "../src/migrate/fixtures/litebans/2.0/typical/seed.sql"
    ))
    .unwrap();
}

const ALL_23: &[(&str, &str, &str)] = &[
    ("LuckPerms", "5.4.102", "sunrise-perms"),
    ("EssentialsX", "2.20.1", "sunrise-essentials"),
    ("WorldGuard", "7.0.10", "sunrise-worldguard"),
    ("GriefPrevention", "16.18.2", "sunrise-claims"),
    ("LiteBans", "2.0.10", "sunrise-moderation"),
    ("Vault", "1.7.3", "sunrise-vault"),
    ("PlaceholderAPI", "2.11.6", "sunrise-papi"),
    ("WorldEdit", "7.3.0", "sunrise-worldedit"),
    ("Multiverse-Core", "4.3.0", "sunrise-multiverse"),
    ("ChunkLoaders", "1.2.0", "sunrise-chunkloaders"),
    ("Chunky", "1.3.9", "sunrise-chunky"),
    ("TAB", "4.1.0", "sunrise-tab"),
    ("DeluxeMenus", "1.16.0", "sunrise-menus"),
    ("spark", "1.10.0", "sunrise-spark"),
    ("SimpleBackups", "2.0.0", "sunrise-backups"),
    ("BanItem", "3.3.0", "sunrise-banitem"),
    ("ClearLag", "3.2.0", "sunrise-clearlag"),
    ("CoreProtect", "22.4.2", "sunrise-coreprotect"),
    ("EssentialsXChat", "2.20.1", "sunrise-chat"),
    ("WatchTower", "1.0.0", "sunrise-watchtower"),
    ("AuctionHouse", "3.0.0", "sunrise-market"),
    ("CombatLog", "1.0.0", "sunrise-combatlog"),
    ("MineResetLite", "4.0.0", "sunrise-miningworlds"),
];

#[test]
fn scan_is_read_only_and_maps_all_23_catalog_plugins() {
    let temp = TempDir::new("scan-23");
    let src = temp.path().join("paper");
    base_fixture(&src, true);
    certified_data_fixture(&src);
    for (name, version, _) in ALL_23 {
        write_jar(
            &src.join("plugins").join(format!("{name}.jar")),
            name,
            version,
        );
    }
    let before = snapshot_tree(&src);

    let (output, json) = run_json(&["migrate", "scan", &s(&src), "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(json["schema"], "migrate.report/v1");
    assert_eq!(json["source_unchanged"], Value::Bool(true));
    assert_eq!(json["plugin_jars_total"], 23);
    assert_eq!(json["coverage"]["total_source_plugins"], 23);
    assert_eq!(json["coverage"]["mapped"], 23);
    assert_eq!(json["coverage"]["mapped_certified"], 6);
    assert_eq!(json["coverage"]["mapped_config_only"], 17);
    assert_eq!(json["coverage"]["mapped_no_data"], 0);
    assert_eq!(json["coverage"]["unmapped"], 0);
    assert_eq!(json["coverage"]["certified_importers_detected"], 6);
    assert_eq!(json["minecraft"]["data_version"], 4671);
    assert_eq!(json["server"]["online_mode"], Value::Bool(true));

    let slugs: Vec<&str> = json["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|plugin| plugin["sunrise_plugin"].as_str())
        .collect();
    for (_, _, expected) in ALL_23 {
        assert!(slugs.contains(expected), "missing mapping for {expected}");
    }
    for importer in [
        "luckperms",
        "essentialsx",
        "worldguard",
        "griefprevention",
        "coreprotect",
        "litebans",
    ] {
        assert!(
            json["certified_detections"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["importer"] == importer && d["detected"] == Value::Bool(true)),
            "importer {importer} not detected"
        );
    }

    let manifest_text = json["suggested_sunrise_server_toml"].as_str().unwrap();
    let manifest: toml::Value = toml::from_str(manifest_text).expect("suggested manifest parses");
    assert_eq!(manifest["schema"].as_integer(), Some(1));
    let ids: Vec<&str> = manifest["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert_eq!(ids.len(), 23);
    for (_, _, expected) in ALL_23 {
        assert!(ids.contains(expected));
    }
    assert!(manifest_text.contains("allow_wasm = false"));
    let server_toml: toml::Value =
        toml::from_str(json["suggested_server_toml"].as_str().unwrap()).unwrap();
    assert_eq!(server_toml["server"]["online_mode"].as_bool(), Some(true));
    assert_eq!(server_toml["server"]["max_players"].as_integer(), Some(37));
    assert_eq!(server_toml["world"]["name"].as_str(), Some("world"));

    let manifest_path = temp.path().join("suggested-sunrise-server.toml");
    write_file(&manifest_path, manifest_text.as_bytes());
    let validate = run_cli(&["server-build", &s(&manifest_path), "--validate-only"]);
    assert_eq!(
        validate.status.code(),
        Some(0),
        "suggested manifest rejected by server-build: {}",
        String::from_utf8_lossy(&validate.stdout)
    );

    let after = snapshot_tree(&src);
    assert_eq!(before, after, "scan must not modify the source tree");
}

#[test]
fn unmapped_jar_emits_port_slice_guidance_and_policy_flag() {
    let temp = TempDir::new("unmapped");
    let src = temp.path().join("paper");
    base_fixture(&src, true);
    write_jar(&src.join("plugins/CustomShop.jar"), "CustomShop", "1.2.3");

    let (output, json) = run_json(&["migrate", "scan", &s(&src), "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_UNMAPPED_PLUGIN")
    );
    let plugin = json["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["file"].as_str().unwrap().contains("CustomShop"))
        .unwrap();
    assert_eq!(plugin["classification"], "unmapped");
    let commands: Vec<&str> = plugin["port_guidance"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        commands
            .iter()
            .any(|c| c.contains("sunrise-plugin audit-java"))
    );
    assert!(
        commands
            .iter()
            .any(|c| c.contains("sunrise-plugin port-slice"))
    );
    assert!(
        commands
            .iter()
            .any(|c| c.contains("sunrise-plugin scaffold"))
    );
    assert!(commands.iter().any(|c| c.contains("sunrise-plugin sim")));
    assert!(commands.iter().any(|c| c.contains("sunrise-plugin bench")));
    assert!(commands.iter().any(|c| c.contains("sunrise-plugin verify")));
    assert!(commands.iter().all(|c| c.contains("customshop")));

    let report_path = temp.path().join("report.json");
    let (accepted_output, accepted) = run_json(&[
        "migrate",
        "scan",
        &s(&src),
        "--json",
        "--accept-unmapped-plugins",
        "--report",
        &s(&report_path),
    ]);
    assert_eq!(accepted_output.status.code(), Some(0));
    assert!(
        accepted["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "W_UNMAPPED_PLUGIN")
    );
    assert!(report_path.is_file());
    let report_json: Value =
        serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(report_json["schema"], "migrate.report/v1");
}

#[test]
fn offline_uuid_guard_fails_closed_on_mismatch_and_collision() {
    let temp = TempDir::new("uuid-guard");
    let mismatch = temp.path().join("mismatch");
    base_fixture(&mismatch, false);
    write_file(&mismatch.join("ops.json"), b"[]");
    write_file(
        &mismatch.join("usercache.json"),
        b"[{\"name\":\"Alex\",\"uuid\":\"11111111-1111-4111-8111-111111111111\"}]",
    );
    let (output, json) = run_json(&["migrate", "scan", &s(&mismatch), "--json"]);
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(json["identity_guard"]["status"], "blocked");
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "offline_uuid_guard"
                && b["message"].as_str().unwrap().contains("Alex"))
    );
    let ack = "offline_uuid_guard:mismatch:Alex:11111111-1111-4111-8111-111111111111";
    let (acked_output, acked) = run_json(&[
        "migrate",
        "scan",
        &s(&mismatch),
        "--json",
        "--acknowledge",
        ack,
    ]);
    assert_eq!(acked_output.status.code(), Some(0));
    assert_eq!(acked["acknowledgements"][0], ack);
    assert_eq!(acked["blockers"].as_array().unwrap().len(), 0);

    let collision = temp.path().join("collision");
    base_fixture(&collision, false);
    write_file(&collision.join("ops.json"), b"[]");
    write_file(
        &collision.join("usercache.json"),
        b"[{\"name\":\"Alex\",\"uuid\":\"11111111-1111-4111-8111-111111111111\"},{\"name\":\"Steve\",\"uuid\":\"11111111-1111-4111-8111-111111111111\"}]",
    );
    let (collision_output, collision_json) =
        run_json(&["migrate", "scan", &s(&collision), "--json"]);
    assert_eq!(collision_output.status.code(), Some(5));
    assert_eq!(collision_json["identity_guard"]["status"], "blocked");
    assert!(
        collision_json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "offline_uuid_guard"
                && b["message"].as_str().unwrap().contains("collision"))
    );

    let clean = temp.path().join("clean");
    base_fixture(&clean, false);
    write_file(&clean.join("ops.json"), b"[]");
    write_file(
        &clean.join("usercache.json"),
        b"[{\"name\":\"Notch\",\"uuid\":\"b50ad385-829d-3141-a216-7e7d7539ba7f\"}]",
    );
    let (clean_output, clean_json) = run_json(&["migrate", "scan", &s(&clean), "--json"]);
    assert_eq!(clean_output.status.code(), Some(0));
    assert_eq!(clean_json["identity_guard"]["status"], "ok");
    assert!(
        clean_json["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "offline_uuid_guard")
    );
}

#[test]
fn ambiguous_jar_identity_and_version_fail_closed() {
    let temp = TempDir::new("ambiguous");
    let duplicate = temp.path().join("duplicate");
    base_fixture(&duplicate, true);
    write_jar(
        &duplicate.join("plugins/LuckPerms-a.jar"),
        "LuckPerms",
        "5.4.102",
    );
    write_jar(
        &duplicate.join("plugins/LuckPerms-b.jar"),
        "LuckPerms",
        "5.4.102",
    );
    let (output, json) = run_json(&["migrate", "scan", &s(&duplicate), "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(json["coverage"]["ambiguous"], 2);
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_AMBIGUOUS_PLUGIN_IDENTITY")
    );

    let bad_version = temp.path().join("bad-version");
    base_fixture(&bad_version, true);
    write_jar(
        &bad_version.join("plugins/LuckPerms.jar"),
        "LuckPerms",
        "3.0.1",
    );
    let (output, json) = run_json(&["migrate", "scan", &s(&bad_version), "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_AMBIGUOUS_PLUGIN_VERSION")
    );
}

#[test]
fn plan_and_dry_run_are_semantic_and_write_nothing() {
    let temp = TempDir::new("dry-run");
    let src = temp.path().join("paper");
    base_fixture(&src, true);
    certified_data_fixture(&src);
    write_jar(&src.join("plugins/LuckPerms.jar"), "LuckPerms", "5.4.102");
    write_jar(&src.join("plugins/Vault.jar"), "Vault", "1.7.3");
    let out = temp.path().join("sunrise");
    let before = snapshot_tree(&src);

    let (plan_output, plan) = run_json(&["migrate", "plan", &s(&src), "--out", &s(&out), "--json"]);
    assert_eq!(plan_output.status.code(), Some(0));
    assert_eq!(plan["schema"], "migrate.diff/v1");
    assert_eq!(plan["dry_run"], Value::Bool(true));
    assert_eq!(plan["status"], "clean");
    assert!(!out.exists(), "plan must not create --out");
    let additions = plan["additions"].as_array().unwrap();
    assert!(additions.iter().any(|item| item["path"] == "world/"));
    assert!(additions.iter().any(|item| item["path"] == "ops.json"));
    assert!(
        additions
            .iter()
            .any(|item| item["path"] == "sunrise-server.toml")
    );
    assert!(
        plan["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "server.toml")
    );
    let importers = plan["importers"].as_array().unwrap();
    let lp = importers
        .iter()
        .find(|item| item["importer_id"] == "luckperms")
        .unwrap();
    assert_eq!(lp["registered"], Value::Bool(true));
    assert_eq!(lp["status"], "planned");
    assert_eq!(lp["counts"]["groups"], 1);
    assert_eq!(lp["counts"]["users"], 1);
    assert_eq!(lp["counts"]["nodes"], 1);
    let lb = importers
        .iter()
        .find(|item| item["importer_id"] == "litebans")
        .unwrap();
    assert_eq!(lb["registered"], Value::Bool(true));
    assert_eq!(lb["status"], "planned");
    assert_eq!(lb["schema"], "litebans:2:sqlite");
    assert_eq!(lb["counts"]["bans"], 4);
    assert_eq!(lb["counts"]["ipbans"], 2);

    let (apply_output, apply) = run_json(&[
        "migrate",
        "apply",
        &s(&src),
        "--out",
        &s(&out),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(apply["schema"], "migrate.diff/v1");
    assert_eq!(apply["dry_run"], Value::Bool(true));
    assert!(!out.exists(), "apply --dry-run must not create --out");
    assert_eq!(
        before,
        snapshot_tree(&src),
        "dry-run must not modify source"
    );
}

#[test]
fn staged_apply_ledger_idempotence_and_rollback() {
    let temp = TempDir::new("staged");
    let src = temp.path().join("paper");
    base_fixture(&src, true);
    write_jar(&src.join("plugins/Vault.jar"), "Vault", "1.7.3");
    let before = snapshot_tree(&src);
    let out = temp.path().join("sunrise");
    let stage = temp.path().join("stage-out");

    let (stage_output, staged) = run_json(&[
        "migrate",
        "apply",
        &s(&src),
        "--out",
        &s(&out),
        "--stage",
        &s(&stage),
        "--json",
    ]);
    assert_eq!(
        stage_output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&stage_output.stderr)
    );
    assert_eq!(staged["status"], "staged");
    assert!(stage.join("server.toml").is_file());
    assert!(stage.join("sunrise-server.toml").is_file());
    assert!(stage.join("ops.json").is_file());
    assert!(stage.join("world/region/r.0.0.mca").is_file());
    assert!(!stage.join("world/session.lock").exists());
    assert!(stage.join(".sunrise-migrate/stage-manifest.json").is_file());
    let ledger_file = out.join(".sunrise/migrate/migration-ledger.json");
    assert!(ledger_file.is_file());
    let ledger: Value = serde_json::from_str(&fs::read_to_string(&ledger_file).unwrap()).unwrap();
    assert_eq!(ledger["schema"], "migrate.ledger/v1");
    assert_eq!(ledger["runs"][0]["status"], "staged");
    assert!(ledger["runs"][0]["source_files"].as_array().unwrap().len() >= 10);
    assert_eq!(before, snapshot_tree(&src));

    let target = temp.path().join("target");
    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&src), "--out", &s(&target), "--json"]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    assert!(target.join("server.toml").is_file());
    assert!(target.join("sunrise-server.toml").is_file());
    assert!(target.join("ops.json").is_file());
    assert!(target.join("world/region/r.0.0.mca").is_file());
    assert!(!target.join("world/session.lock").exists());
    let target_ledger: Value = serde_json::from_str(
        &fs::read_to_string(target.join(".sunrise/migrate/migration-ledger.json")).unwrap(),
    )
    .unwrap();
    let run = &target_ledger["runs"][0];
    assert_eq!(run["status"], "promoted");
    for file in run["files"].as_array().unwrap() {
        let rel = file["path"].as_str().unwrap();
        let expected = file["sha256"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap();
        let actual = sha256_file_hex(&target.join(rel));
        assert_eq!(actual, expected, "ledger checksum mismatch for {rel}");
    }
    assert_eq!(before, snapshot_tree(&src));

    let (rerun_output, rerun) =
        run_json(&["migrate", "apply", &s(&src), "--out", &s(&target), "--json"]);
    assert_eq!(rerun_output.status.code(), Some(0));
    assert_eq!(rerun["status"], "already_migrated");
    let ledger_after: Value = serde_json::from_str(
        &fs::read_to_string(target.join(".sunrise/migrate/migration-ledger.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger_after["runs"].as_array().unwrap().len(), 1);

    write_file(&target.join("server.toml"), b"tampered\n");
    let (tampered_output, tampered) = run_json(&[
        "migrate",
        "rollback",
        &s(&target.join(".sunrise/migrate/migration-ledger.json")),
        "--json",
    ]);
    assert_eq!(tampered_output.status.code(), Some(6));
    assert_eq!(tampered["ok"], Value::Bool(false));
    assert_eq!(tampered["blockers"][0]["code"], "E_TARGET_MODIFIED");
    assert_eq!(fs::read(target.join("server.toml")).unwrap(), b"tampered\n");

    let (rollback_output, rolled_back) = run_json(&[
        "migrate",
        "rollback",
        &s(&target.join(".sunrise/migrate/migration-ledger.json")),
        "--force",
        "--json",
    ]);
    assert_eq!(rollback_output.status.code(), Some(0));
    assert_eq!(rolled_back["status"], "rolled_back");
    assert!(!target.join("server.toml").exists());
    assert!(!target.join("sunrise-server.toml").exists());
    assert!(!target.join("ops.json").exists());
    assert!(!target.join("world/region/r.0.0.mca").exists());
    let ledger_rolled: Value = serde_json::from_str(
        &fs::read_to_string(target.join(".sunrise/migrate/migration-ledger.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger_rolled["runs"][0]["status"], "rolled_back");
    assert_eq!(before, snapshot_tree(&src));
}

#[test]
fn replace_backs_up_previous_target_and_rollback_restores_it() {
    let temp = TempDir::new("replace");
    let src = temp.path().join("paper");
    base_fixture(&src, true);
    write_jar(&src.join("plugins/Vault.jar"), "Vault", "1.7.3");
    let out = temp.path().join("sunrise");
    write_file(&out.join("server.toml"), b"old-server-toml\n");
    write_file(&out.join("keep-me.txt"), b"user-file\n");

    let (blocked_output, blocked) =
        run_json(&["migrate", "apply", &s(&src), "--out", &s(&out), "--json"]);
    assert_eq!(blocked_output.status.code(), Some(2));
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["blockers"][0]["code"], "E_TARGET_NOT_EMPTY");
    assert_eq!(
        fs::read(out.join("server.toml")).unwrap(),
        b"old-server-toml\n"
    );

    let (output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&src),
        "--out",
        &s(&out),
        "--replace",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    assert!(applied["backup_dir"].is_string());
    assert_ne!(
        fs::read(out.join("server.toml")).unwrap(),
        b"old-server-toml\n"
    );
    assert_eq!(fs::read(out.join("keep-me.txt")).unwrap(), b"user-file\n");
    assert!(out.join("ops.json").is_file());
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(out.join(".sunrise/migrate/migration-ledger.json")).unwrap(),
    )
    .unwrap();
    let run = &ledger["runs"][0];
    assert_eq!(run["status"], "promoted");
    let backed_up: Vec<&str> = run["backed_up_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(backed_up.contains(&"server.toml"));
    assert!(backed_up.contains(&"keep-me.txt"));

    let (rollback_output, rolled_back) = run_json(&[
        "migrate",
        "rollback",
        &s(&out.join(".sunrise/migrate/migration-ledger.json")),
        "--json",
    ]);
    assert_eq!(rollback_output.status.code(), Some(0));
    assert_eq!(rolled_back["status"], "rolled_back");
    assert_eq!(
        fs::read(out.join("server.toml")).unwrap(),
        b"old-server-toml\n"
    );
    assert_eq!(fs::read(out.join("keep-me.txt")).unwrap(), b"user-file\n");
    assert!(!out.join("ops.json").exists());
    assert!(!out.join("sunrise-server.toml").exists());
    assert!(!out.join("world/region/r.0.0.mca").exists());
}

fn sha256_file_hex(path: &Path) -> String {
    assert!(path.is_file(), "missing file {}", path.display());
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .unwrap_or_else(|err| panic!("sha256sum: {err}"));
    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace().next().unwrap().to_owned()
}
