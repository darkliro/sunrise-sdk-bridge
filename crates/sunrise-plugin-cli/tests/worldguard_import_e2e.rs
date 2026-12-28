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
            "sunrise-plugin-wg-{label}-{}-{unique}",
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
    write_file(
        &root.join("usercache.json"),
        br#"[{"name":"Player301","uuid":"00000000-0000-0000-0000-000000000301","expiresOn":"2030-01-01 00:00:00 +0000"},{"name":"Player302","uuid":"00000000-0000-0000-0000-000000000302","expiresOn":"2030-01-01 00:00:00 +0000"}]"#,
    );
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures/worldguard/7.0")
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
    let path = out.join("plugins/sunrise-worldguard/regions.sqlite");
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
    let plan_imp = importer_entry(&plan, "worldguard");
    assert_eq!(plan_imp["registered"], Value::Bool(true));
    assert_eq!(plan_imp["status"], "planned");
    assert_eq!(
        plan_imp["schema"],
        "worldguard:7.x:worlds-regions-yml+config"
    );
    for (key, value) in &expected {
        assert_eq!(
            plan_imp["counts"][key].as_u64(),
            Some(*value),
            "count mismatch for {key}: {}",
            plan_imp["counts"]
        );
    }
    assert!(!out.exists(), "plan must not create --out");
    assert_eq!(before, snapshot_tree(&paper), "plan modified source");

    let paper_str = s(&paper);
    let out_str = s(&out);
    let (dry_output, dry) = run_json(&[
        "migrate",
        "apply",
        &paper_str,
        "--out",
        &out_str,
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
    let imp = importer_entry(&applied, "worldguard");
    assert_eq!(imp["status"], "imported");
    assert_eq!(
        imp["outputs"][0]["path"],
        "plugins/sunrise-worldguard/regions.sqlite"
    );

    let conn = open_target(&out);
    let meta_value = |key: &str| -> String {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(meta_value("schema_version"), "1");
    assert_eq!(
        meta_value("source_schema"),
        "worldguard:7.x:worlds-regions-yml+config"
    );
    assert_eq!(table_count(&conn, "worlds"), 2);
    assert_eq!(table_count(&conn, "regions"), 6);
    assert_eq!(table_count(&conn, "region_members"), 3);
    assert_eq!(table_count(&conn, "region_flags"), 9);

    let world_names: Vec<String> = conn
        .prepare("SELECT name FROM worlds ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(world_names, vec!["world", "world_nether"]);
    let world_folders: Vec<String> = conn
        .prepare("SELECT folder FROM worlds ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(world_folders, vec!["world", "world_nether"]);

    let spawn_id: i64 = conn
        .query_row("SELECT id FROM regions WHERE name = 'spawn'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let arena_id: i64 = conn
        .query_row("SELECT id FROM regions WHERE name = 'arena'", [], |row| {
            row.get(0)
        })
        .unwrap();
    type SpawnRow = (
        i64,
        String,
        String,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        i64,
        Option<i64>,
        Option<String>,
    );
    let spawn: SpawnRow = conn
        .query_row(
            "SELECT id, shape, type, min_x, min_y, min_z, max_x, max_y, max_z, priority, parent_id, polygon_points FROM regions WHERE name = 'spawn'",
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
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        spawn,
        (
            spawn_id,
            "cuboid".to_owned(),
            "cuboid".to_owned(),
            -10.0,
            0.0,
            -10.0,
            10.0,
            255.0,
            10.0,
            10,
            None,
            None
        )
    );
    let shop_parent: Option<i64> = conn
        .query_row(
            "SELECT parent_id FROM regions WHERE name = 'spawn_shop'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(shop_parent, Some(spawn_id));
    assert_ne!(arena_id, spawn_id);
    let arena: (String, String, Option<f64>, Option<String>) = conn
        .query_row(
            "SELECT shape, type, min_x, polygon_points FROM regions WHERE name = 'arena'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(arena.0, "poly2d");
    assert_eq!(arena.1, "poly2d");
    assert_eq!(arena.2, None);
    let points: Value = serde_json::from_str(&arena.3.unwrap()).unwrap();
    assert_eq!(
        points,
        serde_json::json!([
            {"x": 100.0, "z": 100.0},
            {"x": 140.0, "z": 100.0},
            {"x": 140.0, "z": 140.0},
            {"x": 100.0, "z": 140.0}
        ])
    );
    let global_rows: Vec<(String, String, i64)> = conn
        .prepare(
            "SELECT r.name, r.shape, r.world_id FROM regions r WHERE r.shape = 'global' ORDER BY r.id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        global_rows,
        vec![
            ("__global__".to_owned(), "global".to_owned(), 1),
            ("__global__".to_owned(), "global".to_owned(), 2)
        ]
    );
    let fortress_shape: String = conn
        .query_row(
            "SELECT shape FROM regions WHERE name = 'fortress'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(fortress_shape, "cuboid");

    let owner: (String, Option<String>, String) = conn
        .query_row(
            "SELECT m.uuid, m.name, m.role FROM region_members m JOIN regions r ON r.id = m.region_id WHERE r.name = 'spawn' AND m.role = 'owner'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        owner,
        (
            "00000000-0000-0000-0000-000000000301".to_owned(),
            Some("Player301".to_owned()),
            "owner".to_owned()
        )
    );
    let member: (String, Option<String>, String) = conn
        .query_row(
            "SELECT m.uuid, m.name, m.role FROM region_members m JOIN regions r ON r.id = m.region_id WHERE r.name = 'spawn' AND m.role = 'member'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        member,
        (
            "00000000-0000-0000-0000-000000000302".to_owned(),
            Some("Player302".to_owned()),
            "member".to_owned()
        )
    );

    let flag = |region: &str, key: &str| -> (String, String) {
        conn.query_row(
            "SELECT f.value_json, f.type FROM region_flags f JOIN regions r ON r.id = f.region_id WHERE r.name = ?1 AND f.flag_key = ?2",
            [region, key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(
        flag("spawn", "pvp"),
        ("\"deny\"".to_owned(), "state".to_owned())
    );
    assert_eq!(
        flag("spawn", "greeting"),
        ("\"Welcome to spawn\"".to_owned(), "string".to_owned())
    );
    assert_eq!(flag("spawn", "heal"), ("5".to_owned(), "int".to_owned()));
    assert_eq!(
        flag("spawn", "deny-spawn"),
        (
            "[\"zombie\",\"skeleton\"]".to_owned(),
            "string_list".to_owned()
        )
    );
    assert_eq!(
        flag("spawn_shop", "build"),
        ("\"allow\"".to_owned(), "state".to_owned())
    );
    assert_eq!(
        flag("arena", "pvp"),
        ("\"allow\"".to_owned(), "state".to_owned())
    );
    assert_eq!(
        flag("__global__", "invincible"),
        ("\"deny\"".to_owned(), "state".to_owned())
    );

    let provenance: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM regions WHERE source_system = 'worldguard' AND source_row_id != '' AND import_run_id != ''",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provenance, 6);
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
        !out.join("plugins/sunrise-worldguard/regions.sqlite")
            .exists()
    );
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn negative_fixtures_fail_loud_without_writes() {
    let cases = [
        ("unknown-flag", "E_UNKNOWN_FLAG"),
        ("cycle", "E_REGION_CYCLE"),
        ("missing-parent", "E_REGION_PARENT_MISSING"),
        ("global-duplicate", "E_GLOBAL_DUPLICATE"),
        ("missing-world", "E_WORLD_MISSING"),
        ("unknown-top-key", "E_UNKNOWN_KEY"),
        ("degenerate", "E_DEGENERATE_GEOMETRY"),
        ("unknown-shape", "E_SHAPE_UNSUPPORTED"),
        ("unknown-member", "E_MEMBER_UNRESOLVED"),
        ("corrupt-yaml", "E_SCHEMA_UNSUPPORTED"),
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
fn unknown_flag_requires_flag_map_or_acknowledgement() {
    let temp = TempDir::new("unknown-flag-map");
    let paper = prepare_fixture_paper(&temp, "negative/unknown-flag");
    let flag_map = temp.path().join("flagmap.toml");
    write_file(
        &flag_map,
        b"[flags.\"worldguardextraflags:fly\"]\ntarget = \"extra-fly\"\ntype = \"bool\"\n",
    );
    let out = temp.path().join("sunrise");
    let (plan_output, plan) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&out),
        "--flag-map",
        &s(&flag_map),
        "--json",
    ]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&plan_output.stdout)
    );
    assert!(plan["blockers"].as_array().unwrap().is_empty());
    let imp = importer_entry(&plan, "worldguard");
    assert_eq!(imp["counts"]["flags"], 1);
    assert!(
        imp.get("unsupported_flags")
            .and_then(Value::as_array)
            .map(Vec::is_empty)
            .unwrap_or(true)
    );

    let (apply_output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--flag-map",
        &s(&flag_map),
        "--json",
    ]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    let conn = open_target(&out);
    let row: (String, String, String) = conn
        .query_row(
            "SELECT flag_key, value_json, type FROM region_flags",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        ("extra-fly".to_owned(), "true".to_owned(), "bool".to_owned())
    );
    drop(conn);

    let temp2 = TempDir::new("unknown-flag-ack");
    let paper2 = prepare_fixture_paper(&temp2, "negative/unknown-flag");
    let out2 = temp2.path().join("sunrise");
    let ack = "worldguard.flag:world/custom/worldguardextraflags:fly";
    let (plan2_output, plan2) = run_json(&[
        "migrate",
        "plan",
        &s(&paper2),
        "--out",
        &s(&out2),
        "--acknowledge",
        ack,
        "--json",
    ]);
    assert_eq!(plan2_output.status.code(), Some(0));
    let imp2 = importer_entry(&plan2, "worldguard");
    assert_eq!(
        imp2["unsupported_flags"],
        serde_json::json!(["world/custom/worldguardextraflags:fly=true"])
    );
    assert_eq!(imp2["counts"]["flags"], 0);
    assert_eq!(imp2["counts"]["unsupported_flags"], 1);

    let (apply2_output, applied2) = run_json(&[
        "migrate",
        "apply",
        &s(&paper2),
        "--out",
        &s(&out2),
        "--acknowledge",
        ack,
        "--json",
    ]);
    assert_eq!(apply2_output.status.code(), Some(0));
    assert_eq!(applied2["status"], "promoted");
    let imp2_applied = importer_entry(&applied2, "worldguard");
    assert_eq!(
        imp2_applied["unsupported_flags"],
        serde_json::json!(["world/custom/worldguardextraflags:fly=true"])
    );
    assert_eq!(imp2_applied["acknowledgements"], serde_json::json!([ack]));
    let ledger_path = out2.join(".sunrise/migrate/migration-ledger.json");
    let ledger: Value = serde_json::from_str(&fs::read_to_string(&ledger_path).unwrap()).unwrap();
    let ledger_imp = &ledger["runs"][0]["importers"][0];
    assert_eq!(ledger_imp["id"], "worldguard");
    assert_eq!(
        ledger_imp["unsupported_flags"],
        serde_json::json!(["world/custom/worldguardextraflags:fly=true"])
    );
    assert_eq!(ledger_imp["acknowledgements"], serde_json::json!([ack]));
    let conn2 = open_target(&out2);
    assert_eq!(table_count(&conn2, "region_flags"), 0);
}

#[test]
fn legacy_regions_file_is_reported_and_mapped() {
    let temp = TempDir::new("legacy");
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/WorldGuard/regions.yml"),
        b"regions:\n  legacy_spawn:\n    min: {x: 0.0, y: 0.0, z: 0.0}\n    max: {x: 20.0, y: 64.0, z: 20.0}\n    priority: 3\n    flags:\n      pvp: deny\n",
    );
    let out = temp.path().join("sunrise");
    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&plan_output.stdout)
    );
    assert!(
        plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == "W_WORLDGUARD_LEGACY"),
        "missing legacy warning: {}",
        plan["warnings"]
    );
    let imp = importer_entry(&plan, "worldguard");
    assert!(
        imp["schema"]
            .as_str()
            .unwrap()
            .starts_with("worldguard:6.x:legacy-regions-yml")
    );
    assert_eq!(imp["counts"]["regions"], 1);
    assert_eq!(imp["counts"]["worlds"], 1);

    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    let conn = open_target(&out);
    let (world_name, region_name, priority): (String, String, i64) = conn
        .query_row(
            "SELECT w.name, r.name, r.priority FROM regions r JOIN worlds w ON w.id = r.world_id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (world_name.as_str(), region_name.as_str(), priority),
        ("world", "legacy_spawn", 3)
    );
}
