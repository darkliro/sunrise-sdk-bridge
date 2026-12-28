CREATE TABLE litebans_bans (
  id INTEGER PRIMARY KEY,
  time INTEGER NOT NULL,
  until INTEGER NOT NULL,
  uuid TEXT,
  ip TEXT,
  reason TEXT NOT NULL,
  banned_by_uuid TEXT,
  banned_by_name TEXT,
  removed_by_uuid TEXT,
  removed_by_name TEXT,
  removed_by_date INTEGER,
  ipban INTEGER NOT NULL,
  active INTEGER NOT NULL,
  server_scope TEXT,
  server_origin TEXT,
  silent INTEGER NOT NULL
);
CREATE TABLE litebans_mutes (
  id INTEGER PRIMARY KEY,
  time INTEGER NOT NULL,
  until INTEGER NOT NULL,
  uuid TEXT,
  ip TEXT,
  reason TEXT NOT NULL,
  muted_by_uuid TEXT,
  muted_by_name TEXT,
  removed_by_uuid TEXT,
  removed_by_name TEXT,
  removed_by_date INTEGER,
  active INTEGER NOT NULL,
  server_scope TEXT,
  server_origin TEXT,
  silent INTEGER NOT NULL
);
CREATE TABLE litebans_warnings (
  id INTEGER PRIMARY KEY,
  time INTEGER NOT NULL,
  until INTEGER NOT NULL,
  uuid TEXT,
  reason TEXT NOT NULL,
  warned_by_uuid TEXT,
  warned_by_name TEXT,
  removed_by_uuid TEXT,
  removed_by_name TEXT,
  removed_by_date INTEGER,
  active INTEGER NOT NULL,
  server_scope TEXT,
  server_origin TEXT,
  silent INTEGER NOT NULL
);
CREATE TABLE litebans_kicks (
  id INTEGER PRIMARY KEY,
  time INTEGER NOT NULL,
  uuid TEXT NOT NULL,
  reason TEXT NOT NULL,
  kicked_by_uuid TEXT,
  kicked_by_name TEXT,
  server_scope TEXT,
  server_origin TEXT,
  silent INTEGER NOT NULL
);
CREATE TABLE litebans_history (
  id INTEGER PRIMARY KEY,
  date INTEGER NOT NULL,
  uuid TEXT,
  name TEXT,
  ip TEXT,
  action TEXT NOT NULL,
  reason TEXT NOT NULL,
  actor_uuid TEXT,
  actor_name TEXT,
  server_scope TEXT,
  server_origin TEXT
);
CREATE TABLE litebans_players (
  uuid TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  ip TEXT
);
