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
            "sunrise-plugin-gp-{label}-{}-{unique}",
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures/griefprevention/16.18")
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
    let path = out.join("plugins/sunrise-claims/claims.sqlite");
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
    let plan_imp = importer_entry(&plan, "griefprevention");
    assert_eq!(plan_imp["registered"], Value::Bool(true));
    assert_eq!(plan_imp["status"], "planned");
    assert_eq!(
        plan_imp["schema"],
        "griefprevention:16.x:claimdata-yml+playerdata+config"
    );
    for (key, value) in &expected {
        assert_eq!(
            plan_imp["counts"][key].as_u64(),
            Some(*value),
            "count mismatch for {key}: {}",
            plan_imp["counts"]
        );
    }
    let plan_warnings = plan["warnings"].as_array().unwrap();
    assert!(
        plan_warnings
            .iter()
            .any(|warning| warning["code"] == "W_GRIEFPREVENTION_CONFIG_REAUTHOR")
    );
    assert!(
        plan_warnings
            .iter()
            .any(|warning| warning["code"] == "W_GRIEFPREVENTION_SWAPPED_CORNERS")
    );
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
    let imp = importer_entry(&applied, "griefprevention");
    assert_eq!(imp["status"], "imported");
    assert_eq!(
        imp["outputs"][0]["path"],
        "plugins/sunrise-claims/claims.sqlite"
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
        "griefprevention:16.x:claimdata-yml+playerdata+config"
    );
    assert_eq!(table_count(&conn, "worlds"), 2);
    assert_eq!(table_count(&conn, "claims"), 5);
    assert_eq!(table_count(&conn, "claim_trust"), 7);
    assert_eq!(table_count(&conn, "player_claim_blocks"), 2);

    let world_names: Vec<String> = conn
        .prepare("SELECT name FROM worlds ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(world_names, vec!["world", "world_nether"]);

    type ClaimRow = (
        Option<String>,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        String,
        Option<i64>,
        i64,
        Option<String>,
    );
    let claim = |id: i64| -> ClaimRow {
        conn.query_row(
            "SELECT owner_uuid, min_x, min_y, min_z, max_x, max_y, max_z, type, parent_id, resizable, spawn_json FROM claims WHERE id = ?1",
            [id],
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
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(
        claim(1001),
        (
            Some("00000000-0000-0000-0000-000000000501".to_owned()),
            0,
            60,
            0,
            100,
            80,
            100,
            "3d".to_owned(),
            None,
            1,
            None
        )
    );
    assert_eq!(claim(1002).8, Some(1001));
    assert_eq!(claim(1003).8, Some(1001));
    assert_eq!(
        claim(1004),
        (
            None,
            -100,
            0,
            -100,
            100,
            128,
            100,
            "2d".to_owned(),
            None,
            1,
            None
        )
    );
    let swapped = claim(1005);
    assert_eq!(
        swapped.0.as_deref(),
        Some("00000000-0000-0000-0000-000000000502")
    );
    assert_eq!((swapped.1, swapped.2, swapped.3), (150, 64, 250));
    assert_eq!((swapped.4, swapped.5, swapped.6), (200, 64, 300));
    assert_eq!(swapped.7, "2d");
    let spawn: Value = serde_json::from_str(swapped.10.as_deref().unwrap()).unwrap();
    assert_eq!(
        spawn,
        serde_json::json!({"x": 175.0, "y": 70.0, "z": 275.0, "yaw": 90.0, "pitch": 0.0})
    );

    let trust_rows: Vec<(i64, Option<String>, i64, String)> = conn
        .prepare(
            "SELECT claim_id, grantee_uuid, public, level FROM claim_trust ORDER BY claim_id, id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        trust_rows,
        vec![
            (
                1001,
                Some("00000000-0000-0000-0000-000000000502".to_owned()),
                0,
                "access".to_owned()
            ),
            (1001, None, 1, "access".to_owned()),
            (
                1001,
                Some("00000000-0000-0000-0000-000000000503".to_owned()),
                0,
                "container".to_owned()
            ),
            (
                1001,
                Some("00000000-0000-0000-0000-000000000504".to_owned()),
                0,
                "build".to_owned()
            ),
            (
                1001,
                Some("00000000-0000-0000-0000-000000000505".to_owned()),
                0,
                "permission".to_owned()
            ),
            (
                1001,
                Some("00000000-0000-0000-0000-000000000506".to_owned()),
                0,
                "permission".to_owned()
            ),
            (
                1002,
                Some("00000000-0000-0000-0000-000000000502".to_owned()),
                0,
                "access".to_owned()
            ),
        ]
    );

    let player_rows: Vec<(String, i64, i64)> = conn
        .prepare("SELECT uuid, accrued_blocks, bonus_blocks FROM player_claim_blocks ORDER BY uuid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        player_rows,
        vec![
            ("00000000-0000-0000-0000-000000000501".to_owned(), 1200, 50),
            ("00000000-0000-0000-0000-000000000502".to_owned(), 300, 0),
        ]
    );

    let provenance: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM claims WHERE source_system = 'griefprevention' AND source_row_id != '' AND import_run_id != ''",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provenance, 5);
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
    assert!(!out.join("plugins/sunrise-claims/claims.sqlite").exists());
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn negative_fixtures_fail_loud_without_writes() {
    let cases = [
        ("overlap", "E_CLAIM_OVERLAP", 2),
        ("orphan", "E_SUBDIVISION_ORPHAN", 2),
        ("outside-parent", "E_SUBDIVISION_OUTSIDE_PARENT", 2),
        ("cycle", "E_SUBDIVISION_CYCLE", 2),
        ("corrupt-yaml", "E_SCHEMA_UNSUPPORTED", 2),
        ("unknown-field", "E_UNKNOWN_CLAIM_FIELD", 2),
        ("invalid-uuid", "E_INVALID_UUID", 2),
        ("unresolved-trust", "E_TRUST_UNRESOLVED", 2),
        ("identity-conflict", "E_IDENTITY_CONFLICT", 5),
        ("missing-world", "E_WORLD_MISSING", 2),
        ("bad-coords", "E_COORDINATE_INVALID", 2),
        ("bad-player-balance", "E_INVALID_PLAYER_BALANCE", 2),
        ("unknown-player-field", "E_UNKNOWN_PLAYER_FIELD", 2),
        ("mixed-store", "E_CLAIM_STORE_AMBIGUOUS", 2),
    ];
    for (fixture, expected_code, expected_exit) in cases {
        let temp = TempDir::new(&format!("neg-{fixture}"));
        let paper = prepare_fixture_paper(&temp, &format!("negative/{fixture}"));
        if fixture == "mixed-store" {
            let mut header = b"SQLite format 3\0".to_vec();
            header.extend_from_slice(&[0u8; 100]);
            write_file(
                &paper.join("plugins/GriefPreventionData/database.db"),
                &header,
            );
        }
        let before = snapshot_tree(&paper);
        let out = temp.path().join("sunrise");
        let (plan_output, plan) =
            run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(
            plan_output.status.code(),
            Some(expected_exit),
            "fixture {fixture} expected exit {expected_exit}: {}",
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
        assert_eq!(apply_output.status.code(), Some(expected_exit));
        assert_eq!(apply["status"], "blocked");
        assert!(!out.exists(), "fixture {fixture} apply created --out");
        assert_eq!(
            before,
            snapshot_tree(&paper),
            "fixture {fixture} apply modified source"
        );
    }
}
