#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use serde_json::Value;

const CLI: &str = env!("CARGO_BIN_EXE_sunrise-plugin");
type ActorRow = (i64, String, String, Option<String>, Option<String>);
type BlockRow = (
    String,
    i64,
    String,
    String,
    String,
    i64,
    i64,
    i64,
    String,
    i64,
    String,
);
type ContainerRow = (String, String, i64, i64, Option<Vec<u8>>);

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-cp-{label}-{}-{unique}",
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

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures/coreprotect/22.4")
}

fn build_database(db_path: &Path, mutation: Option<&str>) {
    let conn = Connection::open(db_path).unwrap();
    conn.execute_batch(&fs::read_to_string(fixture_dir().join("typical/schema.sql")).unwrap())
        .unwrap();
    conn.execute_batch(&fs::read_to_string(fixture_dir().join("typical/seed.sql")).unwrap())
        .unwrap();
    if let Some(sql) = mutation {
        conn.execute_batch(sql).unwrap();
    }
}

fn prepare_fixture_paper(temp: &TempDir, mutation: Option<&str>) -> PathBuf {
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    let db = paper.join("plugins/CoreProtect/database.db");
    if let Some(parent) = db.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    build_database(&db, mutation);
    paper
}

fn fixture_expected() -> BTreeMap<String, u64> {
    let text = fs::read_to_string(fixture_dir().join("typical/fixture.toml")).unwrap();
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
    let path = out.join("plugins/sunrise-coreprotect/coreprotect.sqlite");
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
    let paper = prepare_fixture_paper(&temp, None);
    let expected = fixture_expected();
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
    let plan_imp = importer_entry(&plan, "coreprotect");
    assert_eq!(plan_imp["registered"], Value::Bool(true));
    assert_eq!(plan_imp["status"], "planned");
    assert_eq!(plan_imp["schema"], "coreprotect:22:sqlite");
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
    let imp = importer_entry(&applied, "coreprotect");
    assert_eq!(imp["status"], "imported");
    assert_eq!(
        imp["outputs"][0]["path"],
        "plugins/sunrise-coreprotect/coreprotect.sqlite"
    );

    let conn = open_target(&out);
    let meta_value = |key: &str| -> String {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(meta_value("schema_version"), "1");
    assert_eq!(meta_value("source_schema"), "coreprotect:22:sqlite");
    assert_eq!(meta_value("source_version"), "22");
    assert_eq!(table_count(&conn, "users"), 4);
    assert_eq!(table_count(&conn, "worlds"), 2);
    assert_eq!(table_count(&conn, "materials"), 5);
    assert_eq!(table_count(&conn, "blocks"), 6);
    assert_eq!(table_count(&conn, "containers"), 3);
    assert_eq!(table_count(&conn, "messages"), 4);
    assert_eq!(table_count(&conn, "sessions"), 3);

    let actors: Vec<ActorRow> = conn
        .prepare("SELECT source_id, actor, actor_kind, uuid, name FROM users ORDER BY source_id")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        actors,
        vec![
            (
                1,
                "00000000-0000-0000-0000-000000000901".to_owned(),
                "player".to_owned(),
                Some("00000000-0000-0000-0000-000000000901".to_owned()),
                Some("Alice".to_owned()),
            ),
            (
                2,
                "#tnt".to_owned(),
                "system".to_owned(),
                None,
                Some("#tnt".to_owned())
            ),
            (
                3,
                "unknown:user:3".to_owned(),
                "unknown".to_owned(),
                None,
                Some("UnknownOne".to_owned()),
            ),
            (
                4,
                "00000000-0000-0000-0000-000000000902".to_owned(),
                "player".to_owned(),
                Some("00000000-0000-0000-0000-000000000902".to_owned()),
                Some("Bob".to_owned()),
            ),
        ]
    );

    let worlds: Vec<(i64, String, String)> = conn
        .prepare("SELECT source_id, name, source_name FROM worlds ORDER BY source_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        worlds,
        vec![
            (1, "world".to_owned(), "world".to_owned()),
            (
                2,
                "world_nether".to_owned(),
                "minecraft:the_nether".to_owned()
            ),
        ]
    );

    let blocks: Vec<BlockRow> = conn
        .prepare(
            "SELECT source_row_id, created_at_ms, actor, actor_kind, world_id, x, y, z, action, rolled_back, block_state FROM blocks ORDER BY CAST(source_row_id AS INTEGER)",
        )
        .unwrap()
        .query_map([], |row| {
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
            ))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(blocks.len(), 6);
    assert_eq!(
        blocks[0],
        (
            "1".to_owned(),
            1_700_000_000_000,
            "00000000-0000-0000-0000-000000000901".to_owned(),
            "player".to_owned(),
            "world".to_owned(),
            10,
            64,
            20,
            "break".to_owned(),
            0,
            "minecraft:stone".to_owned(),
        )
    );
    assert_eq!(
        blocks[1],
        (
            "2".to_owned(),
            1_700_000_001_000,
            "00000000-0000-0000-0000-000000000901".to_owned(),
            "player".to_owned(),
            "world_nether".to_owned(),
            10,
            64,
            20,
            "place".to_owned(),
            0,
            "minecraft:oak_stairs[facing=north,half=bottom]".to_owned(),
        )
    );
    assert_eq!(blocks[2].2, "#tnt");
    assert_eq!(blocks[2].3, "system");
    assert_eq!(blocks[2].8, "interact");
    assert_eq!(blocks[2].9, 1);
    assert_eq!(blocks[2].10, "minecraft:chest");
    assert_eq!(blocks[3].2, "unknown:user:3");
    assert_eq!(blocks[3].3, "unknown");
    assert_eq!(
        blocks[4].10,
        "minecraft:oak_stairs[facing=east,waterlogged=true]"
    );
    let raw_nbt: Vec<u8> = conn
        .query_row(
            "SELECT raw_state FROM blocks WHERE source_row_id = '3'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw_nbt, vec![0x0a, 0, 0, 0]);
    let raw_hash: String = conn
        .query_row(
            "SELECT raw_state_sha256 FROM blocks WHERE source_row_id = '3'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw_hash.len(), 64);

    let containers: Vec<ContainerRow> = conn
        .prepare(
            "SELECT source_row_id, action, amount, rolled_back, item_nbt FROM containers ORDER BY CAST(source_row_id AS INTEGER)",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        containers,
        vec![
            (
                "1".to_owned(),
                "add".to_owned(),
                4,
                0,
                Some(vec![0x0a, 0, 0, 0])
            ),
            ("2".to_owned(), "remove".to_owned(), 2, 0, None),
            ("3".to_owned(), "add".to_owned(), 1, 1, None),
        ]
    );

    let messages: Vec<(String, String, String)> = conn
        .prepare("SELECT kind, message, actor FROM messages ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        messages,
        vec![
            (
                "chat".to_owned(),
                "Hello world".to_owned(),
                "00000000-0000-0000-0000-000000000901".to_owned()
            ),
            ("chat".to_owned(), "#tnt test".to_owned(), "#tnt".to_owned()),
            (
                "command".to_owned(),
                "/home spawn".to_owned(),
                "00000000-0000-0000-0000-000000000901".to_owned()
            ),
            (
                "command".to_owned(),
                "/tp 0 64 0".to_owned(),
                "00000000-0000-0000-0000-000000000902".to_owned()
            ),
        ]
    );

    let sessions: Vec<(String, i64, String)> = conn
        .prepare("SELECT action, rolled_back, world_id FROM sessions ORDER BY CAST(source_row_id AS INTEGER)")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        sessions,
        vec![
            ("login".to_owned(), 0, "world".to_owned()),
            ("logout".to_owned(), 0, "world".to_owned()),
            ("login".to_owned(), 1, "world".to_owned()),
        ]
    );
    let rolled_back: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM blocks WHERE rolled_back = 1)
                  + (SELECT COUNT(*) FROM containers WHERE rolled_back = 1)
                  + (SELECT COUNT(*) FROM sessions WHERE rolled_back = 1)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rolled_back, 4);
    let provenance: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM blocks WHERE source_system = 'coreprotect' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM containers WHERE source_system = 'coreprotect' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM messages WHERE source_system = 'coreprotect' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM sessions WHERE source_system = 'coreprotect' AND source_row_id != '' AND import_run_id != '')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provenance, 6 + 3 + 4 + 3);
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
        !out.join("plugins/sunrise-coreprotect/coreprotect.sqlite")
            .exists()
    );
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn since_filter_windows_all_history_tables() {
    let temp = TempDir::new("since");
    let paper = prepare_fixture_paper(&temp, None);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let old = now - 60 * 86_400;
    let recent = now - 10 * 86_400;
    let db = paper.join("plugins/CoreProtect/database.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&format!(
            "UPDATE co_block SET time = CASE WHEN row IN (4,5,6) THEN {recent} ELSE {old} END;
             UPDATE co_container SET time = CASE WHEN row = 1 THEN {old} ELSE {recent} END;
             UPDATE co_chat SET time = CASE WHEN row = 1 THEN {old} ELSE {recent} END;
             UPDATE co_command SET time = CASE WHEN row = 1 THEN {old} ELSE {recent} END;
             UPDATE co_session SET time = CASE WHEN row = 1 THEN {old} ELSE {recent} END;"
        ))
        .unwrap();
    }
    let out = temp.path().join("sunrise");
    let (plan_output, plan) = run_json(&[
        "migrate",
        "plan",
        &s(&paper),
        "--out",
        &s(&out),
        "--since",
        "30",
        "--json",
    ]);
    assert_eq!(plan_output.status.code(), Some(0));
    let imp = importer_entry(&plan, "coreprotect");
    assert_eq!(imp["counts"]["blocks"].as_u64(), Some(3));
    assert_eq!(imp["counts"]["containers"].as_u64(), Some(2));
    assert_eq!(imp["counts"]["chat"].as_u64(), Some(1));
    assert_eq!(imp["counts"]["command"].as_u64(), Some(1));
    assert_eq!(imp["counts"]["sessions"].as_u64(), Some(2));
    assert_eq!(imp["counts"]["users"].as_u64(), Some(4));
    assert!(!out.exists());

    let (apply_output, applied) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--since",
        "30",
        "--json",
    ]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    let conn = open_target(&out);
    assert_eq!(table_count(&conn, "blocks"), 3);
    assert_eq!(table_count(&conn, "containers"), 2);
    assert_eq!(table_count(&conn, "messages"), 2);
    assert_eq!(table_count(&conn, "sessions"), 2);
    let old_rows: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM blocks WHERE created_at_ms < ?1 * 1000)
                  + (SELECT COUNT(*) FROM messages WHERE message = 'Hello world')
                  + (SELECT COUNT(*) FROM sessions WHERE created_at_ms < ?1 * 1000)",
            [now - 30 * 86_400],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_rows, 0);
}

#[test]
fn large_source_streams_in_batches_with_row_parity() {
    let temp = TempDir::new("batched");
    let paper = prepare_fixture_paper(&temp, None);
    let db = paper.join("plugins/CoreProtect/database.db");
    {
        let conn = Connection::open(&db).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for row in 100..1200u64 {
            tx.execute(
                "INSERT INTO co_block (row, time, user, wid, x, y, z, type, data, meta, blockdata, action, rolled_back)
                 VALUES (?1, ?2, 1, 1, ?3, 64, 0, 1, 0, NULL, NULL, 1, 0)",
                rusqlite::params![row as i64, 1_700_100_000i64 + row as i64, row as i64],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let out = temp.path().join("sunrise");
    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        apply_output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&apply_output.stderr)
    );
    assert_eq!(applied["status"], "promoted");
    let imp = importer_entry(&applied, "coreprotect");
    assert_eq!(imp["counts"]["blocks"].as_u64(), Some(6 + 1100));
    let conn = open_target(&out);
    assert_eq!(table_count(&conn, "blocks"), 6 + 1100);
}

#[test]
fn negative_fixtures_fail_loud_without_writes() {
    let cases = [
        ("unsupported-version", "E_SCHEMA_UNSUPPORTED"),
        ("unknown-table", "E_UNKNOWN_TABLE"),
        ("mismatched-columns", "E_SCHEMA_UNSUPPORTED"),
        ("unmappable-block", "E_BLOCK_STATE_UNMAPPED"),
        ("unknown-action", "E_ACTION_UNKNOWN"),
        ("malformed-nbt", "E_NBT_MALFORMED"),
        ("missing-world", "E_WORLD_UNRESOLVED"),
    ];
    for (name, expected_code) in cases {
        let dir = fixture_dir().join("negative").join(name);
        let meta: toml::Value =
            toml::from_str(&fs::read_to_string(dir.join("fixture.toml")).unwrap()).unwrap();
        assert_eq!(meta["expected_error"].as_str(), Some(expected_code));
        let mutation = meta["mutation"].as_str().unwrap().to_owned();
        let temp = TempDir::new(&format!("neg-{name}"));
        let paper = prepare_fixture_paper(&temp, Some(&mutation));
        let before = snapshot_tree(&paper);
        let out = temp.path().join("sunrise");
        let (plan_output, plan) =
            run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(
            plan_output.status.code(),
            Some(2),
            "fixture {name}: {}",
            String::from_utf8_lossy(&plan_output.stdout)
        );
        assert!(
            plan["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker["code"] == expected_code),
            "fixture {name} missing blocker {expected_code}: {}",
            plan["blockers"]
        );
        assert!(!out.exists(), "fixture {name} plan created --out");
        assert_eq!(
            before,
            snapshot_tree(&paper),
            "fixture {name} modified source"
        );
        let (apply_output, apply) =
            run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(apply_output.status.code(), Some(2));
        assert_eq!(apply["status"], "blocked");
        assert!(!out.exists(), "fixture {name} apply created --out");
    }

    let temp = TempDir::new("neg-corrupt");
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/CoreProtect/database.db"),
        b"SQLite format 3\0corrupt-but-header-only",
    );
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");
    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(plan_output.status.code(), Some(2));
    assert!(
        plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "E_CORRUPT_TABLE"
                || blocker["code"] == "E_SCHEMA_UNSUPPORTED")
    );
    assert!(!out.exists());
    assert_eq!(before, snapshot_tree(&paper));
}
