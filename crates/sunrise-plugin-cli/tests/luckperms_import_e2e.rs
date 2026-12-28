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
            "sunrise-plugin-lp-{label}-{}-{unique}",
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
}

fn fixture_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/migrate/fixtures/luckperms/5.4")
        .join(case)
}

fn prepare_paper(temp: &TempDir, case: &str) -> PathBuf {
    let paper = temp.path().join("paper");
    base_fixture(&paper);
    copy_dir(&fixture_dir(case).join("source"), &paper);
    if case == "sqlite-typical" {
        let db = paper.join("plugins/LuckPerms/luckperms-sqlite.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&fs::read_to_string(fixture_dir(case).join("schema.sql")).unwrap())
            .unwrap();
        conn.execute_batch(&fs::read_to_string(fixture_dir(case).join("seed.sql")).unwrap())
            .unwrap();
    }
    paper
}

fn fixture_expected(case: &str) -> (BTreeMap<String, u64>, Vec<String>) {
    let text = fs::read_to_string(fixture_dir(case).join("fixture.toml")).unwrap();
    let value: toml::Value = toml::from_str(&text).unwrap();
    let expected = value["expected"]
        .as_table()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), value.as_integer().unwrap() as u64))
        .collect();
    let warnings = value
        .get("warnings")
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default();
    (expected, warnings)
}

fn assert_importer_counts(json: &Value, expected: &BTreeMap<String, u64>) {
    let importer = json["importers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["importer_id"] == "luckperms")
        .expect("luckperms importer entry");
    assert_eq!(importer["registered"], Value::Bool(true));
    assert_eq!(importer["status"], "planned");
    for (key, value) in expected {
        assert_eq!(
            importer["counts"][key].as_u64(),
            Some(*value),
            "count mismatch for {key}: {}",
            importer["counts"]
        );
    }
}

fn assert_warning(json: &Value, code: &str) {
    assert!(
        json["importers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["importer_id"] == "luckperms")
            .unwrap()["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == code),
        "missing warning {code} in {}",
        json["importers"]
    );
}

fn open_target(out: &Path) -> Connection {
    let path = out.join("plugins/sunrise-perms/permissions.sqlite");
    assert!(path.is_file(), "missing target {}", path.display());
    Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap()
}

fn count(conn: &Connection, table: &str, predicate: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE {predicate}"),
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn yaml_typical_dry_run_stage_apply_idempotence_and_rollback() {
    let temp = TempDir::new("yaml-typical");
    let paper = prepare_paper(&temp, "yaml-typical");
    let (expected, warnings) = fixture_expected("yaml-typical");
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");

    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stderr: {}\n{}",
        String::from_utf8_lossy(&plan_output.stderr),
        String::from_utf8_lossy(&plan_output.stdout)
    );
    assert_importer_counts(&plan, &expected);
    for warning in &warnings {
        assert_warning(&plan, warning);
    }
    let schema = plan["importers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["importer_id"] == "luckperms")
        .unwrap()["schema"]
        .as_str()
        .unwrap();
    assert_eq!(schema, "luckperms:yaml:yaml-storage-v1");
    assert!(!out.exists(), "dry-run must not create --out");
    assert_eq!(before, snapshot_tree(&paper), "dry-run modified source");

    let (apply_dry_output, apply_dry) = run_json(&[
        "migrate",
        "apply",
        &s(&paper),
        "--out",
        &s(&out),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(apply_dry_output.status.code(), Some(0));
    assert_eq!(apply_dry["dry_run"], Value::Bool(true));
    assert!(!out.exists());

    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        apply_output.status.code(),
        Some(0),
        "apply failed: {}\n{}",
        String::from_utf8_lossy(&apply_output.stderr),
        String::from_utf8_lossy(&apply_output.stdout)
    );
    assert_eq!(applied["status"], "promoted");
    assert_eq!(before, snapshot_tree(&paper), "apply modified source");
    let importer = &applied["importers"][0];
    assert_eq!(importer["id"], "luckperms");
    assert_eq!(importer["status"], "imported");
    assert_eq!(
        importer["outputs"][0]["path"],
        "plugins/sunrise-perms/permissions.sqlite"
    );

    let conn = open_target(&out);
    assert_eq!(
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "1"
    );
    let (weight, display, prefix, suffix): (i64, String, String, String) = conn
        .query_row(
            "SELECT weight, display_name, primary_prefix, primary_suffix FROM groups WHERE name = 'admin'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(weight, 100);
    assert_eq!(display, "Admin");
    assert_eq!(prefix, "&c[Admin] ");
    assert_eq!(suffix, "&r");
    let moderator_suffix: String = conn
        .query_row(
            "SELECT primary_suffix FROM groups WHERE name = 'moderator'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(moderator_suffix, "&7[Mod]");
    let (uuid, username, primary_group, user_prefix): (String, String, String, String) = conn
        .query_row(
            "SELECT uuid, username, primary_group, prefix FROM users",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(uuid, "00000000-0000-0000-0000-000000000010");
    assert_eq!(username, "Player001");
    assert_eq!(primary_group, "default");
    assert_eq!(user_prefix, "&aPlayer ");

    let (effect, context_json, expires): (String, String, Option<i64>) = conn
        .query_row(
            "SELECT effect, context_json, expires_at_ms FROM nodes WHERE owner_type = 'user' AND permission = 'temp.vip'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(effect, "allow");
    assert_eq!(
        context_json,
        r#"{"custom_key":"custom","server":"survival","world":"world"}"#
    );
    assert_eq!(expires, Some(1_600_000_000_000));
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'group' AND owner_id = 'default' AND permission = 'essentials.home' AND effect = 'deny'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'user' AND owner_id = '00000000-0000-0000-0000-000000000010' AND permission = 'group.moderator'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "inheritance",
            "group_name = 'admin' AND parent_group = 'moderator' AND effect = 'allow'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "inheritance",
            "group_name = 'moderator' AND parent_group = 'default' AND effect = 'allow'"
        ),
        1
    );
    let meta_count = count(&conn, "meta", "owner_type = 'group' AND key = 'prefix'");
    assert_eq!(meta_count, 2);
    let (priority, meta_ctx, meta_expiry): (i64, String, Option<i64>) = conn
        .query_row(
            "SELECT priority, context_json, expires_at_ms FROM meta WHERE owner_type = 'user' AND key = 'prefix' AND priority = 150",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(priority, 150);
    assert_eq!(meta_ctx, "{}");
    assert_eq!(meta_expiry, None);
    let tracks: Vec<(String, i64, String)> = conn
        .prepare("SELECT name, position, group_name FROM tracks ORDER BY position")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        tracks,
        vec![
            ("staff".to_owned(), 0, "moderator".to_owned()),
            ("staff".to_owned(), 1, "admin".to_owned())
        ]
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "source_system = 'luckperms' AND import_run_id != '' AND source_key != ''"
        ),
        count(&conn, "nodes", "1 = 1")
    );
    assert_eq!(
        count(
            &conn,
            "groups",
            "source_system = 'luckperms' AND import_run_id != ''"
        ),
        3
    );
    // expired node remains imported with past expiry
    assert_eq!(count(&conn, "nodes", "expires_at_ms = 1600000000000"), 1);
    drop(conn);

    let (rerun_output, rerun) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(rerun_output.status.code(), Some(0));
    assert_eq!(rerun["status"], "already_migrated");
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(out.join(".sunrise/migrate/migration-ledger.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ledger["runs"].as_array().unwrap().len(), 1);

    let (rollback_output, rolled_back) = run_json(&[
        "migrate",
        "rollback",
        &s(&out.join(".sunrise/migrate/migration-ledger.json")),
        "--json",
    ]);
    assert_eq!(rollback_output.status.code(), Some(0));
    assert_eq!(rolled_back["status"], "rolled_back");
    assert!(
        !out.join("plugins/sunrise-perms/permissions.sqlite")
            .exists()
    );
    assert_eq!(before, snapshot_tree(&paper), "rollback touched source");
}

#[test]
fn json_fixture_imports_with_negation_contexts_and_expiry() {
    let temp = TempDir::new("json-typical");
    let paper = prepare_paper(&temp, "json-typical");
    let (expected, _) = fixture_expected("json-typical");
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");

    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(plan_output.status.code(), Some(0));
    assert_importer_counts(&plan, &expected);
    let schema = plan["importers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["importer_id"] == "luckperms")
        .unwrap()["schema"]
        .as_str()
        .unwrap();
    assert_eq!(schema, "luckperms:json:json-storage-v1");

    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    assert_eq!(before, snapshot_tree(&paper));
    let conn = open_target(&out);
    assert_eq!(
        count(
            &conn,
            "nodes",
            "permission = 'member.chat' AND effect = 'deny'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "permission = 'vip.fly' AND effect = 'allow' AND expires_at_ms = 1900000000000 AND context_json = '{\"world\":\"world\"}'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "inheritance",
            "group_name = 'member' AND parent_group = 'vip'"
        ),
        1
    );
    let user_prefix: String = conn
        .query_row(
            "SELECT prefix FROM users WHERE uuid = '00000000-0000-0000-0000-000000000020'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(user_prefix, "&eVIP ");
    let track: (i64, String) = conn
        .query_row(
            "SELECT position, group_name FROM tracks WHERE name = 'donor'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(track, (0, "vip".to_owned()));
}

#[test]
fn sqlite_fixture_imports_with_contexts_tracks_and_expired_nodes() {
    let temp = TempDir::new("sqlite-typical");
    let paper = prepare_paper(&temp, "sqlite-typical");
    let (expected, warnings) = fixture_expected("sqlite-typical");
    let before = snapshot_tree(&paper);
    let out = temp.path().join("sunrise");

    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        plan_output.status.code(),
        Some(0),
        "stderr: {}\n{}",
        String::from_utf8_lossy(&plan_output.stderr),
        String::from_utf8_lossy(&plan_output.stdout)
    );
    assert_importer_counts(&plan, &expected);
    for warning in &warnings {
        assert_warning(&plan, warning);
    }
    let schema = plan["importers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["importer_id"] == "luckperms")
        .unwrap()["schema"]
        .as_str()
        .unwrap();
    assert!(schema.starts_with("luckperms:sqlite:sqlite:"));
    assert!(!out.exists());

    let (apply_output, applied) =
        run_json(&["migrate", "apply", &s(&paper), "--out", &s(&out), "--json"]);
    assert_eq!(apply_output.status.code(), Some(0));
    assert_eq!(applied["status"], "promoted");
    assert_eq!(before, snapshot_tree(&paper));
    let conn = open_target(&out);
    assert_eq!(
        count(
            &conn,
            "groups",
            "name = 'vip' AND primary_prefix = '&6[VIP]'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "users",
            "uuid = '00000000-0000-0000-0000-000000000030' AND primary_group = 'vip'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'group' AND owner_id = 'vip' AND permission = 'essentials.fly' AND effect = 'allow' AND context_json = '{\"world\":\"world\"}'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'group' AND owner_id = 'vip' AND permission = 'essentials.fly' AND effect = 'deny' AND context_json = '{\"server\":\"lobby\"}' AND expires_at_ms = 1900000000000"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'user' AND permission = 'essentials.give' AND effect = 'deny' AND context_json = '{\"region\":\"spawn\",\"world\":\"world\"}'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "owner_type = 'user' AND permission = 'group.vip' AND effect = 'allow'"
        ),
        1
    );
    assert_eq!(
        count(
            &conn,
            "nodes",
            "expires_at_ms IS NOT NULL AND expires_at_ms < 1700000000000"
        ),
        2
    );
    assert_eq!(
        count(
            &conn,
            "inheritance",
            "group_name = 'vip' AND parent_group = 'default'"
        ),
        1
    );
    let tracks: Vec<(String, i64)> = conn
        .prepare("SELECT group_name, position FROM tracks WHERE name = 'staff' ORDER BY position")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        tracks,
        vec![("vip".to_owned(), 1), ("default".to_owned(), 2)]
    );
}

fn write_lp(paper: &Path, relative: &str, content: &str) {
    write_file(
        &paper.join("plugins/LuckPerms").join(relative),
        content.as_bytes(),
    );
}

fn assert_blocked(case: &str, paper: &Path, expected_code: &str) {
    let before = snapshot_tree(paper);
    let out = paper.parent().unwrap().join(format!("out-{case}"));
    let (plan_output, plan) =
        run_json(&["migrate", "plan", &s(paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        plan_output.status.code(),
        Some(2),
        "case {case} expected exit 2, stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&plan_output.stdout),
        String::from_utf8_lossy(&plan_output.stderr)
    );
    assert!(
        plan["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == expected_code),
        "case {case} missing blocker {expected_code}: {}",
        plan["blockers"]
    );
    assert!(!out.exists(), "case {case} dry-run created --out");
    let (apply_output, _) = run_json(&["migrate", "apply", &s(paper), "--out", &s(&out), "--json"]);
    assert_eq!(
        apply_output.status.code(),
        Some(2),
        "case {case} apply expected exit 2"
    );
    assert!(!out.exists(), "case {case} blocked apply created --out");
    assert_eq!(before, snapshot_tree(paper), "case {case} modified source");
}

fn negative_paper(temp: &TempDir, label: &str) -> PathBuf {
    let paper = temp.path().join(label);
    base_fixture(&paper);
    paper
}

#[test]
fn negated_and_unsupported_schema_fail_loud() {
    let temp = TempDir::new("lp-neg");

    let paper = negative_paper(&temp, "cycle");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/groups/a.yml",
        "name: a\npermissions:\n- group.b\n",
    );
    write_lp(
        &paper,
        "yaml-storage/groups/b.yml",
        "name: b\npermissions:\n- group.a\n",
    );
    assert_blocked("cycle", &paper, "E_INHERITANCE_CYCLE");

    let paper = negative_paper(&temp, "conflict");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(&paper, "yaml-storage/groups/parent.yml", "name: parent\n");
    write_lp(
        &paper,
        "yaml-storage/groups/child.yml",
        "name: child\nparents:\n- parent\npermissions:\n- 'group.parent: false'\n",
    );
    assert_blocked("conflict", &paper, "E_CONFLICTING_INHERITANCE");

    let paper = negative_paper(&temp, "prefix");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/groups/a.yml",
        "name: a\npermissions:\n- prefix.10.One\n- prefix.10.Two\n",
    );
    assert_blocked("prefix", &paper, "E_PREFIX_AMBIGUOUS");

    let paper = negative_paper(&temp, "storage");
    write_lp(&paper, "config.yml", "storage-method: postgres\n");
    assert_blocked("storage", &paper, "E_STORAGE_UNSUPPORTED");

    let paper = negative_paper(&temp, "unknown-key");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/groups/a.yml",
        "name: a\nunknown: true\n",
    );
    assert_blocked("unknown-key", &paper, "E_UNKNOWN_KEY");

    let paper = negative_paper(&temp, "dangling-track");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(&paper, "yaml-storage/groups/a.yml", "name: a\n");
    write_lp(
        &paper,
        "yaml-storage/tracks/staff.yml",
        "name: staff\ngroups:\n- missing\n",
    );
    assert_blocked("dangling-track", &paper, "E_DANGLING_GROUP");

    let paper = negative_paper(&temp, "invalid-uuid");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/users/bad.yml",
        "uuid: not-a-uuid\nname: PlayerBad\n",
    );
    assert_blocked("invalid-uuid", &paper, "E_INVALID_UUID");

    let paper = negative_paper(&temp, "missing-value");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/groups/a.yml",
        "name: a\npermissions:\n- foo.bar: {}\n",
    );
    assert_blocked("missing-value", &paper, "E_INVALID_NODE");

    let paper = negative_paper(&temp, "expiry");
    write_lp(&paper, "config.yml", "storage-method: yaml\n");
    write_lp(
        &paper,
        "yaml-storage/groups/a.yml",
        "name: a\npermissions:\n- foo.bar:\n    value: true\n    expiry: 1\n",
    );
    assert_blocked("expiry", &paper, "E_TIMESTAMP_INVALID");
}

#[test]
fn sqlite_unknown_schema_and_duplicate_track_position_fail_loud() {
    let temp = TempDir::new("lp-sql-neg");

    let paper = negative_paper(&temp, "sql-unknown-table");
    write_lp(&paper, "config.yml", "storage-method: sqlite\n");
    let db_path = paper.join("plugins/LuckPerms/luckperms-sqlite.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE luckperms_players (uuid TEXT, username TEXT);
         CREATE TABLE luckperms_groups (name TEXT);
         CREATE TABLE luckperms_user_permissions (uuid TEXT, permission TEXT, value INTEGER);
         CREATE TABLE luckperms_group_permissions (name TEXT, permission TEXT, value INTEGER);
         CREATE TABLE luckperms_group_inheritance (group_name TEXT, parent_group TEXT);
         CREATE TABLE luckperms_tracks (name TEXT, position INTEGER, group_name TEXT);
         CREATE TABLE luckperms_unknown (id INTEGER, value TEXT);",
    )
    .unwrap();
    drop(conn);
    assert_blocked("sql-unknown-table", &paper, "E_SCHEMA_UNSUPPORTED");

    let paper = negative_paper(&temp, "sql-duplicate-position");
    write_lp(&paper, "config.yml", "storage-method: sqlite\n");
    let db_path = paper.join("plugins/LuckPerms/luckperms-sqlite.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        "{}\nINSERT INTO luckperms_groups (name) VALUES ('default');\nINSERT INTO luckperms_players (uuid, username, primary_group) VALUES ('00000000-0000-0000-0000-000000000040', 'Player004', 'default');\nINSERT INTO luckperms_tracks (name, position, group_name) VALUES ('staff', 1, 'default'), ('staff', 1, 'default');",
        fs::read_to_string(fixture_dir("sqlite-typical").join("schema.sql")).unwrap()
    ))
    .unwrap();
    drop(conn);
    assert_blocked(
        "sql-duplicate-position",
        &paper,
        "E_TRACK_DUPLICATE_POSITION",
    );
}
