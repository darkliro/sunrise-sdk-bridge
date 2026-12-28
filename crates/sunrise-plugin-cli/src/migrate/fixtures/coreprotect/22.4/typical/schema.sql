CREATE TABLE co_version (version INTEGER);
CREATE TABLE co_user (id INTEGER PRIMARY KEY, uuid TEXT, user TEXT);
CREATE TABLE co_world (id INTEGER PRIMARY KEY, world TEXT);
CREATE TABLE co_material_map (id INTEGER PRIMARY KEY, material TEXT);
CREATE TABLE co_block (
  row INTEGER PRIMARY KEY,
  time INTEGER,
  user INTEGER,
  wid INTEGER,
  x INTEGER,
  y INTEGER,
  z INTEGER,
  type INTEGER,
  data INTEGER,
  meta TEXT,
  blockdata BLOB,
  action INTEGER,
  rolled_back INTEGER
);
CREATE TABLE co_container (
  row INTEGER PRIMARY KEY,
  time INTEGER,
  user INTEGER,
  wid INTEGER,
  x INTEGER,
  y INTEGER,
  z INTEGER,
  type INTEGER,
  data INTEGER,
  amount INTEGER,
  metadata BLOB,
  action INTEGER,
  rolled_back INTEGER
);
CREATE TABLE co_chat (
  row INTEGER PRIMARY KEY,
  time INTEGER,
  user INTEGER,
  wid INTEGER,
  x INTEGER,
  y INTEGER,
  z INTEGER,
  message TEXT
);
CREATE TABLE co_command (
  row INTEGER PRIMARY KEY,
  time INTEGER,
  user INTEGER,
  wid INTEGER,
  x INTEGER,
  y INTEGER,
  z INTEGER,
  message TEXT
);
CREATE TABLE co_session (
  row INTEGER PRIMARY KEY,
  time INTEGER,
  user INTEGER,
  wid INTEGER,
  x INTEGER,
  y INTEGER,
  z INTEGER,
  action INTEGER,
  rolled_back INTEGER
);
