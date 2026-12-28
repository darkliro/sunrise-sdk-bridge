CREATE TABLE luckperms_players (
  uuid TEXT NOT NULL PRIMARY KEY,
  username TEXT NOT NULL,
  primary_group TEXT NOT NULL
);
CREATE TABLE luckperms_groups (
  name TEXT NOT NULL PRIMARY KEY
);
CREATE TABLE luckperms_user_permissions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  uuid TEXT NOT NULL,
  permission TEXT NOT NULL,
  value INTEGER NOT NULL,
  server TEXT,
  world TEXT,
  expiry INTEGER,
  contexts TEXT
);
CREATE TABLE luckperms_group_permissions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL,
  permission TEXT NOT NULL,
  value INTEGER NOT NULL,
  server TEXT,
  world TEXT,
  expiry INTEGER,
  contexts TEXT
);
CREATE TABLE luckperms_group_inheritance (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  group_name TEXT NOT NULL,
  parent_group TEXT NOT NULL,
  expiry INTEGER,
  contexts TEXT
);
CREATE TABLE luckperms_tracks (
  name TEXT NOT NULL,
  position INTEGER NOT NULL,
  group_name TEXT NOT NULL
);
