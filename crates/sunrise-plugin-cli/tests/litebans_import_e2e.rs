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
const ALICE: &str = "00000000-0000-0000-0000-000000000a01";
const BOB: &str = "00000000-0000-0000-0000-000000000a02";
const MOD: &str = "00000000-0000-0000-0000-000000000b01";
const FUTURE_MS: i64 = 4_102_444_800_000;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-plugin-lb-{label}-{}-{unique}",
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
    write_file(
        &root.join("usercache.json"),
        format!(
            "[{{\"name\":\"Alice\",\"uuid\":\"{ALICE}\"}},{{\"name\":\"Bob\",\"uuid\":\"{BOB}\"}},{{\"name\":\"Mod\",\"uuid\":\"{MOD}\"}}]"
        )
        .as_bytes(),
    );
    write_file(
        &root.join("banned-players.json"),
        br#"[{"uuid":"00000000-0000-0000-0000-000000000c01","name":"Legacy","created":"2023-01-01T00:00:00.000Z","source":"vanilla","expires":"forever","reason":"legacy"}]"#,
    );
    write_file(
        &root.join("banned-ips.json"),
        br#"[{"ip":"192.0.2.50","created":"2023-01-01T00:00:00.000Z","source":"vanilla","expires":"forever","reason":"legacy-ip"}]"#,
    );
    write_level_dat(&root.join("world/level.dat"), 4671);
    write_file(&root.join("world/region/r.0.0.mca"), b"region");
    write_level_dat(&root.join("world_nether/level.dat"), 4671);
    write_file(
        &root.join("world_nether/region/r.0.0.mca"),
        b"nether-region",
    );
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/migrate/fixtures/litebans/2.0")
}

fn build_database(db_path: &Path, mutation: Option<&str>) {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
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
    let db = paper.join("plugins/LiteBans/litebans.db");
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
    let path = out.join("plugins/sunrise-moderation/moderation.sqlite");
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
    let plan_imp = importer_entry(&plan, "litebans");
    assert_eq!(plan_imp["registered"], Value::Bool(true));
    assert_eq!(plan_imp["status"], "planned");
    assert_eq!(plan_imp["schema"], "litebans:2:sqlite");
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
    let imp = importer_entry(&applied, "litebans");
    assert_eq!(imp["status"], "imported");
    let output_paths: Vec<&str> = imp["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|output| output["path"].as_str())
        .collect();
    assert!(output_paths.contains(&"plugins/sunrise-moderation/moderation.sqlite"));
    assert!(output_paths.contains(&"banned-players.json"));
    assert!(output_paths.contains(&"banned-ips.json"));

    let conn = open_target(&out);
    let meta_value = |key: &str| -> String {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(meta_value("schema_version"), "1");
    assert_eq!(meta_value("source_schema"), "litebans:2:sqlite");
    assert_eq!(meta_value("source_version"), "2");
    assert_eq!(table_count(&conn, "punishments"), 8);
    assert_eq!(table_count(&conn, "warnings"), 2);
    assert_eq!(table_count(&conn, "kicks"), 2);
    assert_eq!(table_count(&conn, "history"), 3);
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM punishments WHERE kind = 'ban'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM punishments WHERE kind = 'ipban'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM punishments WHERE kind = 'mute'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );

    type PunishmentTuple = (
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        i64,
        Option<i64>,
        i64,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
        i64,
        i64,
    );
    let punishment = |source_table: &str, id: &str| -> PunishmentTuple {
        conn.query_row(
            "SELECT kind, target_uuid, target_ip, reason, actor_uuid, actor_name, created_at_ms,
                    expires_at_ms, active, removed_by_uuid, removed_by_name, removed_by_date_ms,
                    server_scope, server_origin, silent, ipban
             FROM punishments WHERE source_table = ?1 AND source_row_id = ?2",
            [source_table, id],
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
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                    row.get(15)?,
                ))
            },
        )
        .unwrap()
    };

    let permanent_ban = punishment("litebans_bans", "1");
    assert_eq!(permanent_ban.0, "ban");
    assert_eq!(permanent_ban.1.as_deref(), Some(ALICE));
    assert_eq!(permanent_ban.2, None);
    assert_eq!(permanent_ban.3, "Griefing spawn");
    assert_eq!(permanent_ban.4.as_deref(), Some(MOD));
    assert_eq!(permanent_ban.5.as_deref(), Some("Mod"));
    assert_eq!(permanent_ban.6, 1_700_000_000_000);
    assert_eq!(permanent_ban.7, None);
    assert_eq!(permanent_ban.8, 1);
    assert_eq!(permanent_ban.12.as_deref(), Some("global"));
    assert_eq!(permanent_ban.13.as_deref(), Some("world"));
    assert_eq!(permanent_ban.14, 0);
    assert_eq!(permanent_ban.15, 0);

    let temp_ban = punishment("litebans_bans", "2");
    assert_eq!(temp_ban.0, "ban");
    assert_eq!(temp_ban.1.as_deref(), Some(BOB));
    assert_eq!(temp_ban.7, Some(FUTURE_MS));
    assert_eq!(temp_ban.8, 1);
    assert_eq!(temp_ban.13.as_deref(), Some("lobby"));
    assert_eq!(temp_ban.14, 1);

    let expired_ban = punishment("litebans_bans", "3");
    assert_eq!(expired_ban.0, "ban");
    assert_eq!(expired_ban.7, Some(1_695_000_000_000));
    assert_eq!(expired_ban.8, 0);

    let ipban = punishment("litebans_bans", "4");
    assert_eq!(ipban.0, "ipban");
    assert_eq!(ipban.1, None);
    assert_eq!(ipban.2.as_deref(), Some("203.0.113.7"));
    assert_eq!(ipban.4, None);
    assert_eq!(ipban.5.as_deref(), Some("#console"));
    assert_eq!(ipban.7, None);
    assert_eq!(ipban.8, 1);
    assert_eq!(ipban.15, 1);

    let ipv6_temp = punishment("litebans_bans", "5");
    assert_eq!(ipv6_temp.0, "ipban");
    assert_eq!(ipv6_temp.2.as_deref(), Some("2001:db8::1"));
    assert_eq!(ipv6_temp.7, Some(FUTURE_MS));
    assert_eq!(ipv6_temp.8, 1);
    assert_eq!(ipv6_temp.15, 0);

    let removed = punishment("litebans_bans", "6");
    assert_eq!(removed.0, "ban");
    assert_eq!(removed.7, None);
    assert_eq!(removed.8, 0);
    assert_eq!(removed.9.as_deref(), Some(MOD));
    assert_eq!(removed.10.as_deref(), Some("Mod"));
    assert_eq!(removed.11, Some(1_700_000_500_000));

    let mute = punishment("litebans_mutes", "1");
    assert_eq!(mute.0, "mute");
    assert_eq!(mute.1.as_deref(), Some(ALICE));
    assert_eq!(mute.2.as_deref(), Some("198.51.100.4"));
    assert_eq!(mute.7, Some(FUTURE_MS));
    assert_eq!(mute.8, 1);

    let warning_rows: Vec<(String, Option<i64>, i64, i64)> = conn
        .prepare(
            "SELECT target_uuid, expires_at_ms, active, silent FROM warnings ORDER BY CAST(source_row_id AS INTEGER)",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        warning_rows,
        vec![
            (ALICE.to_owned(), None, 1, 0),
            (BOB.to_owned(), Some(1_695_000_000_000), 0, 0),
        ]
    );

    let kick_rows: Vec<(String, String, Option<String>, i64)> = conn
        .prepare(
            "SELECT target_uuid, reason, actor_name, silent FROM kicks ORDER BY CAST(source_row_id AS INTEGER)",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        kick_rows,
        vec![
            (
                ALICE.to_owned(),
                "AFK".to_owned(),
                Some("Mod".to_owned()),
                0
            ),
            (
                BOB.to_owned(),
                "Spam".to_owned(),
                Some("#console".to_owned()),
                1
            ),
        ]
    );

    type HistoryRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
    );
    let history_rows: Vec<HistoryRow> = conn
        .prepare(
            "SELECT target_uuid, target_name, target_ip, action_type, actor_uuid, actor_name FROM history ORDER BY CAST(source_row_id AS INTEGER)",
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
            ))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        history_rows,
        vec![
            (
                Some(ALICE.to_owned()),
                Some("Alice".to_owned()),
                Some("198.51.100.20".to_owned()),
                "ban".to_owned(),
                Some(MOD.to_owned()),
                Some("Mod".to_owned()),
            ),
            (
                Some(BOB.to_owned()),
                Some("Bob".to_owned()),
                Some("198.51.100.21".to_owned()),
                "mute".to_owned(),
                None,
                Some("#console".to_owned()),
            ),
            (
                None,
                Some("OfflineGuest".to_owned()),
                None,
                "kick".to_owned(),
                Some(MOD.to_owned()),
                Some("Mod".to_owned()),
            ),
        ]
    );

    let provenance: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM punishments WHERE source_system = 'litebans' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM warnings WHERE source_system = 'litebans' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM kicks WHERE source_system = 'litebans' AND source_row_id != '' AND import_run_id != '')
                  + (SELECT COUNT(*) FROM history WHERE source_system = 'litebans' AND source_row_id != '' AND import_run_id != '')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(provenance, 8 + 2 + 2 + 3);
    drop(conn);

    let banned_players: Value =
        serde_json::from_str(&fs::read_to_string(out.join("banned-players.json")).unwrap())
            .unwrap();
    let players = banned_players.as_array().unwrap();
    assert_eq!(players.len(), 3);
    assert_eq!(players[0]["uuid"], "00000000-0000-0000-0000-000000000c01");
    assert_eq!(players[0]["reason"], "legacy");
    let mut player_by_uuid = BTreeMap::new();
    for entry in players {
        player_by_uuid.insert(entry["uuid"].as_str().unwrap().to_owned(), entry.clone());
    }
    assert_eq!(player_by_uuid[ALICE]["expires"], "forever");
    assert_eq!(player_by_uuid[ALICE]["created"], "2023-11-14T22:13:20.000Z");
    assert_eq!(player_by_uuid[ALICE]["source"], "LiteBans");
    assert_eq!(player_by_uuid[BOB]["expires"], "2100-01-01T00:00:00.000Z");
    assert!(!player_by_uuid.contains_key("00000000-0000-0000-0000-000000000a03"));

    let banned_ips: Value =
        serde_json::from_str(&fs::read_to_string(out.join("banned-ips.json")).unwrap()).unwrap();
    let ips = banned_ips.as_array().unwrap();
    assert_eq!(ips.len(), 3);
    let mut ip_by_addr = BTreeMap::new();
    for entry in ips {
        ip_by_addr.insert(entry["ip"].as_str().unwrap().to_owned(), entry.clone());
    }
    assert_eq!(ip_by_addr["192.0.2.50"]["reason"], "legacy-ip");
    assert_eq!(ip_by_addr["203.0.113.7"]["expires"], "forever");
    assert_eq!(
        ip_by_addr["2001:db8::1"]["expires"],
        "2100-01-01T00:00:00.000Z"
    );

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
        !out.join("plugins/sunrise-moderation/moderation.sqlite")
            .exists()
    );
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn existing_vanilla_entries_are_preserved_and_conflicts_reported() {
    let temp = TempDir::new("conflict");
    let paper = prepare_fixture_paper(&temp, None);
    write_file(
        &paper.join("banned-players.json"),
        format!(
            "[{{\"uuid\":\"{ALICE}\",\"name\":\"Alice\",\"created\":\"2023-01-01T00:00:00.000Z\",\"source\":\"vanilla\",\"expires\":\"forever\",\"reason\":\"preexisting\"}}]"
        )
        .as_bytes(),
    );
    let out = temp.path().join("sunrise");
    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(plan_output.status.code(), Some(0));
    let imp = importer_entry(&plan, "litebans");
    assert!(
        imp["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == "W_LITEBANS_VANILLA_CONFLICT")
    );
    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    let banned_players: Value =
        serde_json::from_str(&fs::read_to_string(out.join("banned-players.json")).unwrap())
            .unwrap();
    let entries = banned_players.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let alice = entries.iter().find(|entry| entry["uuid"] == ALICE).unwrap();
    assert_eq!(alice["reason"], "preexisting");
    assert_eq!(alice["source"], "vanilla");
}

#[test]
fn negative_fixtures_fail_loud_without_writes() {
    let cases = [
        ("unknown-schema", "E_SCHEMA_UNSUPPORTED"),
        ("unknown-table", "E_UNKNOWN_TABLE"),
        ("unsupported-version", "E_SCHEMA_UNSUPPORTED"),
        ("timestamp-seconds", "E_TIMESTAMP_UNIT"),
        ("unknown-sentinel", "E_SENTINEL_UNKNOWN"),
        ("state-inconsistent", "E_STATE_INCONSISTENT"),
        ("invalid-ip", "E_IDENTITY_INVALID"),
        ("invalid-uuid", "E_IDENTITY_INVALID"),
        ("unresolved-actor", "E_IDENTITY_UNRESOLVED"),
        ("missing-table", "E_SCHEMA_UNSUPPORTED"),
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
        let expected_exit = if expected_code.starts_with("E_IDENTITY") {
            5
        } else {
            2
        };
        assert_eq!(
            plan_output.status.code(),
            Some(expected_exit),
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
        assert_eq!(apply_output.status.code(), Some(expected_exit));
        assert_eq!(apply["status"], "blocked");
        assert!(!out.exists(), "fixture {name} apply created --out");
    }

    let temp = TempDir::new("neg-corrupt");
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    write_file(
        &paper.join("plugins/LiteBans/litebans.db"),
        b"SQLite format 3\0corrupt-but-header-only",
    );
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

    for (label, setup) in [
        (
            "neg-config-only",
            Box::new(|base: &Path| {
                write_file(&base.join("config.yml"), b"database: mysql\n");
            }) as Box<dyn Fn(&Path)>,
        ),
        (
            "neg-h2-only",
            Box::new(|base: &Path| {
                write_file(&base.join("litebans.mv.db"), b"h2-local");
            }),
        ),
    ] {
        let temp = TempDir::new(label);
        let paper = temp.path().join("paper");
        base_fixture(&paper);
        setup(&paper.join("plugins/LiteBans"));
        let before = snapshot_tree(&paper);
        let out = temp.path().join("sunrise");
        let (plan_output, plan) =
            run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
        assert_eq!(plan_output.status.code(), Some(2), "{label}");
        assert!(
            plan["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker["code"] == "E_SOURCE_UNSUPPORTED"),
            "{label} blockers: {}",
            plan["blockers"]
        );
        assert!(!out.exists());
        assert_eq!(before, snapshot_tree(&paper));
    }
}
