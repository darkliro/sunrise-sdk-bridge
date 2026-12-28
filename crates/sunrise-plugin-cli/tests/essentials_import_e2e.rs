#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-ess-{label}-{}-{unique}",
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

fn copy_dir(from: &Path, to: &Path) {
    let mut entries: Vec<_> = fs::read_dir(from)
        .unwrap_or_else(|err| panic!("read {}: {err}", from.display()))
        .map(|entry| entry.unwrap())
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy_dir(&source, &target);
        } else {
            write_file(&target, &fs::read(&source).unwrap());
        }
    }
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

fn snapshot_tree(root: &Path) -> BTreeMap<String, (u64, Vec<u8>)> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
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
                out.insert(rel, (mtime, fs::read(&path).unwrap()));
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

fn base_fixture(root: &Path) {
    write_file(
        &root.join("server.properties"),
        b"motd=Sunrise test server\nserver-port=25565\nonline-mode=true\nlevel-name=world\nmax-players=20\n",
    );
    write_file(&root.join("ops.json"), b"[]");
    write_file(&root.join("whitelist.json"), b"[]");
    write_file(&root.join("usercache.json"), b"[]");
    write_file(&root.join("banned-players.json"), b"[]");
    write_file(&root.join("banned-ips.json"), b"[]");
    write_level_dat(&root.join("world/level.dat"), 4671);
    write_file(&root.join("world/region/r.0.0.mca"), b"region");
    write_level_dat(&root.join("world_nether/level.dat"), 4671);
    write_file(
        &root.join("world_nether/region/r.0.0.mca"),
        b"nether-region",
    );
}

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures/essentials/2.20")
}

fn prepare_fixture_paper(temp: &TempDir, fixture: &str) -> PathBuf {
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    copy_dir(&fixture_root().join(fixture).join("source"), &paper);
    paper
}

fn fixture_expected(fixture: &str) -> BTreeMap<String, u64> {
    let text = fs::read_to_string(fixture_root().join(fixture).join("fixture.toml")).unwrap();
    let value: toml::Value = toml::from_str(&text).unwrap();
    value["expected"]
        .as_table()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), value.as_integer().unwrap() as u64))
        .collect()
}

fn importer_entry<'a>(json: &'a Value, id: &str) -> &'a Value {
    json["importers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["importer_id"] == id || entry["id"] == id)
        .unwrap_or_else(|| panic!("missing importer {id} in {}", json["importers"]))
}

fn open_target(out: &Path) -> Connection {
    let path = out.join("plugins/sunrise-essentials/essentials.sqlite");
    assert!(path.is_file(), "missing target {}", path.display());
    Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap()
}

fn table_count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn typical_fixture_plan_apply_parity_idempotence_and_rollback() {
    let temp = TempDir::new("typical");
    let paper = prepare_fixture_paper(&temp, "typical");
    let expected = fixture_expected("typical");
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");

    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&plan_output.stderr),
        String::from_utf8_lossy(&plan_output.stdout)
    );
    let plan_imp = importer_entry(&plan, "essentialsx");
    assert_eq!(plan_imp["registered"], Value::Bool(true));
    assert_eq!(plan_imp["status"], "planned");
    assert!(
        plan_imp["schema"]
            .as_str()
            .unwrap()
            .starts_with("essentialsx:2.x:")
    );
    for (key, value) in &expected {
        assert_eq!(
            plan_imp["counts"][key].as_u64(),
            Some(*value),
            "count mismatch for {key}: {}",
            plan_imp["counts"]
        );
    }
    assert!(
        plan_imp["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == "W_ESSENTIALS_ECONOMY")
    );
    assert!(!out.exists(), "plan must not create --out");
    assert_eq!(before, snapshot_tree(&paper), "plan modified source");

    let (dry_output, dry) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry_output.status.code(), Some(0));
    assert_eq!(dry["dry_run"], Value::Bool(true));
    assert!(!out.exists(), "apply --dry-run must not create --out");

    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        apply_output.status.code(),
        Some(0),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&apply_output.stderr),
        String::from_utf8_lossy(&apply_output.stdout)
    );
    assert_eq!(applied["status"], "promoted");
    assert_eq!(before, snapshot_tree(&paper), "apply modified source");
    let imp = importer_entry(&applied, "essentialsx");
    assert_eq!(imp["status"], "imported");
    assert_eq!(
        imp["outputs"][0]["path"],
        "plugins/sunrise-essentials/essentials.sqlite"
    );

    let conn = open_target(&out);
    let meta_value = |key: &str| -> String {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(meta_value("schema_version"), "1");
    assert_eq!(meta_value("currency_symbol"), "$");
    assert_eq!(meta_value("currency_scale"), "2");
    assert!(meta_value("source_schema").starts_with("essentialsx:2.x:"));
    assert_eq!(table_count(&conn, "users"), 2);
    assert_eq!(table_count(&conn, "homes"), 2);
    assert_eq!(table_count(&conn, "balances"), 2);
    assert_eq!(table_count(&conn, "kit_cooldowns"), 1);
    assert_eq!(table_count(&conn, "warps"), 3);
    assert_eq!(table_count(&conn, "spawn"), 1);
    assert_eq!(table_count(&conn, "kits"), 2);
    assert_eq!(table_count(&conn, "kit_items"), 4);

    let (name, teleport, nickname, muted, jailed, ignore, last_loc, timestamps): (
        String,
        i64,
        String,
        i64,
        i64,
        String,
        String,
        String,
    ) = conn
        .query_row(
            "SELECT last_account_name, teleport_enabled, nickname, muted, jailed, ignore_json, last_location_json, timestamps_json FROM users WHERE uuid = '00000000-0000-0000-0000-000000000101'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(name, "Player101");
    assert_eq!(teleport, 1);
    assert_eq!(nickname, "&6Builder");
    assert_eq!(muted, 0);
    assert_eq!(jailed, 0);
    assert_eq!(ignore, r#"["Player102"]"#);
    assert!(last_loc.contains(r#""world":"world""#));
    assert!(timestamps.contains(r#""login":1700000000000"#));

    let (name2, teleport2, last_loc2): (String, i64, Option<String>) = conn
        .query_row(
            "SELECT last_account_name, teleport_enabled, last_location_json FROM users WHERE uuid = '00000000-0000-0000-0000-000000000102'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(name2, ".Player102");
    assert_eq!(teleport2, 0);
    assert_eq!(last_loc2, None);

    let (world, x, y, z, yaw, pitch): (String, f64, f64, f64, f64, f64) = conn
        .query_row(
            "SELECT world, x, y, z, yaw, pitch FROM homes WHERE uuid = '00000000-0000-0000-0000-000000000101' AND name = 'home'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        (world.as_str(), x, y, z, yaw, pitch),
        ("world", 10.5, 64.0, -20.25, 90.0, 0.0)
    );
    let nether_world: String = conn
        .query_row("SELECT world FROM homes WHERE name = 'base'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(nether_world, "world_nether");

    let sum: i64 = conn
        .query_row("SELECT SUM(amount_minor) FROM balances", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(sum, 11795);
    let b101: i64 = conn
        .query_row(
            "SELECT amount_minor FROM balances WHERE uuid = '00000000-0000-0000-0000-000000000101'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let b102: i64 = conn
        .query_row(
            "SELECT amount_minor FROM balances WHERE uuid = '00000000-0000-0000-0000-000000000102'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((b101, b102), (12345, -550));
    let currency: String = conn
        .query_row("SELECT currency FROM balances LIMIT 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(currency, "$");

    let cooldown: i64 = conn
        .query_row(
            "SELECT cooldown_until_ms FROM kit_cooldowns WHERE uuid = '00000000-0000-0000-0000-000000000101' AND kit_name = 'starter'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cooldown, 1_900_000_000_000);

    let market: (String, f64, f64, f64, f64, f64) = conn
        .query_row(
            "SELECT world, x, y, z, yaw, pitch FROM warps WHERE name = 'market'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        market,
        ("world".to_owned(), 100.25, 64.0, 200.5, -45.0, 10.0)
    );
    let spawn: (String, f64, f64, f64) = conn
        .query_row("SELECT world, x, y, z FROM spawn WHERE id = 1", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap();
    assert_eq!(spawn, ("world".to_owned(), 0.5, 65.0, 0.5));

    let starter_delay: i64 = conn
        .query_row(
            "SELECT delay_seconds FROM kits WHERE name = 'starter'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(starter_delay, 300);
    let starter_item0: String = conn
        .query_row(
            "SELECT item_json FROM kit_items WHERE kit_name = 'starter' AND slot_index = 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let starter_item0: Value = serde_json::from_str(&starter_item0).unwrap();
    assert_eq!(starter_item0["type"], "minecraft:stone");
    assert_eq!(starter_item0["amount"], 16);
    let donor_item: String = conn
        .query_row(
            "SELECT item_json FROM kit_items WHERE kit_name = 'donor' AND slot_index = 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let donor_item: Value = serde_json::from_str(&donor_item).unwrap();
    assert_eq!(donor_item["type"], "minecraft:diamond_sword");
    assert_eq!(donor_item["meta"]["display_name"], "&bDonor Blade");
    assert_eq!(donor_item["meta"]["lore"][0], "&7A blade");
    assert_eq!(donor_item["meta"]["enchants"]["sharpness"], 5);
    assert_eq!(donor_item["meta"]["enchants"]["unbreaking"], 2);
    assert_eq!(donor_item["meta"]["unbreakable"], true);
    let donor_delay: i64 = conn
        .query_row(
            "SELECT delay_seconds FROM kits WHERE name = 'donor'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(donor_delay, 0);

    let provenance_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM users WHERE source_system = 'essentialsx' AND source_row_id != '' AND import_run_id != ''",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provenance_count, 2);
    drop(conn);

    let (rerun_output, rerun) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(rerun_output.status.code(), Some(0));
    assert_eq!(rerun["status"], "already_migrated");
    let ledger_path = out.join(".sunrise/migrate/migration-ledger.json");
    let ledger: Value = serde_json::from_str(&fs::read_to_string(&ledger_path).unwrap()).unwrap();
    assert_eq!(ledger["runs"].as_array().unwrap().len(), 1);

    let (rollback_output, rolled_back) =
        run_json(&["migrate", "rollback", &s(&ledger_path), "--json"]);
    assert_eq!(rollback_output.status.code(), Some(0));
    assert_eq!(rolled_back["status"], "rolled_back");
    assert!(
        !out.join("plugins/sunrise-essentials/essentials.sqlite")
            .exists()
    );
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn negative_fixtures_fail_loud_without_writes() {
    let cases = [
        ("corrupt-yaml", "E_SCHEMA_UNSUPPORTED"),
        ("legacy-name", "E_LEGACY_USERDATA"),
        ("unknown-item", "E_ITEM_UNSUPPORTED"),
        ("precision", "E_CURRENCY_PRECISION"),
        ("vault-ambiguous", "E_ECONOMY_PROVIDER_AMBIGUOUS"),
        ("unknown-key", "E_UNKNOWN_KEY"),
        ("missing-world", "E_WORLD_MISSING"),
    ];
    for (fixture, expected_code) in cases {
        let temp = TempDir::new(&format!("neg-{fixture}"));
        let paper = prepare_fixture_paper(&temp, &format!("negative/{fixture}"));
        let before = snapshot_tree(&paper);
        let out = temp.path().join("sunrise");
        let (plan_output, plan) =
            run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(
            plan_output.status.code(),
            Some(2),
            "fixture {fixture} expected exit 2: {}",
            String::from_utf8_lossy(&plan_output.stdout)
        );
        assert!(
            plan["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker["code"] == expected_code),
            "fixture {fixture} missing blocker {expected_code}: {}",
            plan["blockers"]
        );
        assert!(!out.exists(), "fixture {fixture} plan created --out");
        assert_eq!(
            before,
            snapshot_tree(&paper),
            "fixture {fixture} modified source"
        );

        let (apply_output, apply) =
            run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(apply_output.status.code(), Some(2));
        assert_eq!(apply["status"], "blocked");
        assert!(!out.exists(), "fixture {fixture} apply created --out");
        assert_eq!(
            before,
            snapshot_tree(&paper),
            "fixture {fixture} apply modified source"
        );
    }
}

#[test]
fn legacy_userdata_requires_explicit_resolution_flag_with_usercache() {
    let temp = TempDir::new("legacy");
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    write_file(
        &paper.join("plugins/Essentials/userdata/Player201.yml"),
        b"last-account-name: Player201\nmoney: '10.00'\n",
    );
    write_file(
        &paper.join("usercache.json"),
        b"[{\"name\":\"Player201\",\"uuid\":\"11111111-1111-4111-8111-111111111111\"}]",
    );
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");

    let (blocked_output, blocked) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(blocked_output.status.code(), Some(2));
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_LEGACY_USERDATA")
    );
    assert!(!out.exists());

    let (plan_output, plan) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&out),
        "--resolve-legacy-userdata",
        "--json",
    ]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&plan_output.stdout)
    );
    let imp = importer_entry(&plan, "essentialsx");
    assert_eq!(imp["counts"]["users"], 1);
    assert_eq!(imp["counts"]["balances"], 1);

    let (apply_output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--resolve-legacy-userdata",
        "--json",
    ]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    let imp = importer_entry(&applied, "essentialsx");
    assert!(
        imp["acknowledgements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ack| ack == "essentials.resolve-legacy-userdata:Player201:11111111-1111-4111-8111-111111111111")
    );
    let conn = open_target(&out);
    let uuid: String = conn
        .query_row("SELECT uuid FROM users", [], |row| row.get(0))
        .unwrap();
    assert_eq!(uuid, "11111111-1111-4111-8111-111111111111");
    assert_eq!(before, snapshot_tree(&paper));
}

#[test]
fn economy_provider_and_currency_scale_overrides_are_audited() {
    let temp = TempDir::new("economy");
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    write_file(
        &paper.join("plugins/Essentials/userdata/00000000-0000-0000-0000-000000000301.yml"),
        b"last-account-name: Econ\nmoney: '1.23'\n",
    );
    write_file(&paper.join("plugins/CMI/config.yml"), b"economy: true\n");
    let out = temp.path().join("sunrise");

    let (blocked_output, blocked) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(blocked_output.status.code(), Some(2));
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_EXTERNAL_ECONOMY")
    );

    let (apply_output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--economy-provider",
        "essentials",
        "--json",
    ]);
    assert_eq!(
        apply_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&apply_output.stdout)
    );
    assert_eq!(applied["status"], "promoted");
    let imp = importer_entry(&applied, "essentialsx");
    assert!(
        imp["acknowledgements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ack| ack == "essentials.economy-provider:essentials")
    );
    let conn = open_target(&out);
    let amount: i64 = conn
        .query_row("SELECT amount_minor FROM balances", [], |row| row.get(0))
        .unwrap();
    assert_eq!(amount, 123);
    drop(conn);

    let precision_temp = TempDir::new("precision");
    let precision_paper = precision_temp.path().join("paper");
    base_fixture(&precision_paper);
    write_file(
        &precision_paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    write_file(
        &precision_paper
            .join("plugins/Essentials/userdata/00000000-0000-0000-0000-000000000302.yml"),
        b"last-account-name: Prec\nmoney: '1.234'\n",
    );
    let precision_out = precision_temp.path().join("sunrise");
    let (blocked_output, blocked) = run_json(&[
        "migrate",
        "plan",
        &s(&precision_paper),
        "--out",
        &s(&precision_out),
        "--json",
    ]);
    assert_eq!(blocked_output.status.code(), Some(2));
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_CURRENCY_PRECISION")
    );
    let (scale_output, scaled) = run_json(&[
        "migrate",
        "apply",
        &s(&precision_paper),
        "--out",
        &s(&precision_out),
        "--currency-scale",
        "3",
        "--json",
    ]);
    assert_eq!(
        scale_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&scale_output.stdout)
    );
    assert_eq!(scaled["status"], "promoted");
    let conn = open_target(&precision_out);
    let scale: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'currency_scale'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(scale, "3");
    let amount: i64 = conn
        .query_row("SELECT amount_minor FROM balances", [], |row| row.get(0))
        .unwrap();
    assert_eq!(amount, 1234);

    let (bad_scale_output, bad_scale) = run_json(&[
        "migrate",
        "plan",
        &s(&precision_paper),
        "--out",
        &s(&precision_temp.path().join("other-out")),
        "--currency-scale",
        "10",
        "--json",
    ]);
    assert_eq!(bad_scale_output.status.code(), Some(2));
    assert!(
        bad_scale["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_CURRENCY_SCALE")
    );
}

#[test]
fn acknowledged_unknown_userdata_key_is_recorded_not_dropped_silently() {
    let temp = TempDir::new("unknown-key-ack");
    let paper = prepare_fixture_paper(&temp, "negative/unknown-key");
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");
    let (apply_output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--acknowledge",
        "essentials.key:godmode",
        "--json",
    ]);
    assert_eq!(
        apply_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&apply_output.stdout)
    );
    assert_eq!(applied["status"], "promoted");
    let imp = importer_entry(&applied, "essentialsx");
    assert!(
        imp["acknowledgements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ack| ack == "essentials.key:godmode")
    );
    let conn = open_target(&out);
    let uuid: String = conn
        .query_row("SELECT uuid FROM users", [], |row| row.get(0))
        .unwrap();
    assert_eq!(uuid, "00000000-0000-0000-0000-000000000204");
    assert_eq!(before, snapshot_tree(&paper));
}

#[test]
fn invalid_uuid_and_duplicate_identities_fail_loud() {
    let bad_uuid = TempDir::new("bad-uuid");
    let paper = bad_uuid.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    write_file(
        &paper.join("plugins/Essentials/userdata/not-a-valid-file.yml"),
        b"last-account-name: Broken\n",
    );
    let (output, json) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&bad_uuid.path().join("out")),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_INVALID_UUID")
    );

    let nil_uuid = TempDir::new("nil-uuid");
    let paper = nil_uuid.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    write_file(
        &paper.join("plugins/Essentials/userdata/00000000-0000-0000-0000-000000000000.yml"),
        b"last-account-name: Nil\n",
    );
    let (output, json) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&nil_uuid.path().join("out")),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_INVALID_UUID")
    );

    let duplicate = TempDir::new("duplicate");
    let paper = duplicate.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/Essentials/config.yml"),
        b"currency-symbol: '$'\n",
    );
    let user = "last-account-name: Dup\nmoney: '1.00'\n";
    write_file(
        &paper.join("plugins/Essentials/userdata/12121212-1212-4212-8212-121212121212.yml"),
        user.as_bytes(),
    );
    write_file(
        &paper.join("plugins/Essentials/userdata/12121212-1212-4212-8212-121212121212.yaml"),
        user.as_bytes(),
    );
    let (output, json) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&duplicate.path().join("out")),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        json["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "E_DUPLICATE_CONFLICT")
    );
}
