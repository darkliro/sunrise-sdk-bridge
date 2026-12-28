INSERT INTO luckperms_groups (name) VALUES ('default'), ('vip');
INSERT INTO luckperms_players (uuid, username, primary_group)
VALUES ('00000000-0000-0000-0000-000000000030', 'Player003', 'vip');
INSERT INTO luckperms_group_permissions (name, permission, value, server, world, expiry, contexts)
VALUES
  ('default', 'essentials.help', 1, NULL, NULL, NULL, NULL),
  ('vip', 'prefix.100.&6[VIP]', 1, NULL, NULL, NULL, NULL),
  ('vip', 'essentials.fly', 1, NULL, 'world', NULL, '{"world":"world"}'),
  ('vip', 'essentials.fly', 0, 'lobby', NULL, 1900000000000, NULL),
  ('vip', 'vip.temp', 1, NULL, NULL, 1600000000000, NULL);
INSERT INTO luckperms_group_inheritance (group_name, parent_group, expiry, contexts)
VALUES ('vip', 'default', NULL, NULL);
INSERT INTO luckperms_user_permissions (uuid, permission, value, server, world, expiry, contexts)
VALUES
  ('00000000-0000-0000-0000-000000000030', 'group.vip', 1, NULL, NULL, NULL, NULL),
  ('00000000-0000-0000-0000-000000000030', 'essentials.give', 0, NULL, NULL, NULL, '{"world":"world","region":"spawn"}'),
  ('00000000-0000-0000-0000-000000000030', 'user.old', 1, NULL, NULL, 1600000000000, NULL);
INSERT INTO luckperms_tracks (name, position, group_name)
VALUES ('staff', 1, 'vip'), ('staff', 2, 'default');
