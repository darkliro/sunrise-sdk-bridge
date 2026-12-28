INSERT INTO litebans_players (uuid, name, ip) VALUES
  ('00000000-0000-0000-0000-000000000a01', 'Alice', '198.51.100.20'),
  ('00000000-0000-0000-0000-000000000a02', 'Bob', '198.51.100.21');
INSERT INTO litebans_bans
  (id, time, until, uuid, ip, reason, banned_by_uuid, banned_by_name, removed_by_uuid, removed_by_name, removed_by_date, ipban, active, server_scope, server_origin, silent)
VALUES
  (1, 1700000000000, 0, '00000000-0000-0000-0000-000000000a01', NULL, 'Griefing spawn', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 0, 1, 'global', 'world', 0),
  (2, 1700000100000, 4102444800000, '00000000-0000-0000-0000-000000000a02', NULL, 'Spam', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 0, 1, 'global', 'lobby', 1),
  (3, 1690000000000, 1695000000000, '00000000-0000-0000-0000-000000000a01', NULL, 'Old temp', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 0, 0, 'global', 'world', 0),
  (4, 1700000200000, 0, NULL, '203.0.113.7', 'Botnet', NULL, '#console', NULL, NULL, NULL, 1, 1, 'global', 'world', 0),
  (5, 1700000300000, 4102444800000, NULL, '2001:db8::1', 'IPv6 abuse', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 0, 1, 'global', 'world', 0),
  (6, 1700000400000, 0, '00000000-0000-0000-0000-000000000a02', NULL, 'Mistake', '00000000-0000-0000-0000-000000000b01', 'Mod', '00000000-0000-0000-0000-000000000b01', 'Mod', 1700000500000, 0, 0, 'global', 'world', 0);
INSERT INTO litebans_mutes
  (id, time, until, uuid, ip, reason, muted_by_uuid, muted_by_name, removed_by_uuid, removed_by_name, removed_by_date, active, server_scope, server_origin, silent)
VALUES
  (1, 1700001000000, 4102444800000, '00000000-0000-0000-0000-000000000a01', '198.51.100.4', 'Caps', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 1, 'global', 'world', 0),
  (2, 1690000000000, 0, '00000000-0000-0000-0000-000000000a02', NULL, 'Old mute', '00000000-0000-0000-0000-000000000b01', 'Mod', '00000000-0000-0000-0000-000000000b01', 'Mod', 1691000000000, 0, 'global', 'world', 0);
INSERT INTO litebans_warnings
  (id, time, until, uuid, reason, warned_by_uuid, warned_by_name, removed_by_uuid, removed_by_name, removed_by_date, active, server_scope, server_origin, silent)
VALUES
  (1, 1700001100000, 0, '00000000-0000-0000-0000-000000000a01', 'Warning 1', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 1, 'global', 'world', 0),
  (2, 1690000000000, 1695000000000, '00000000-0000-0000-0000-000000000a02', 'Old warning', '00000000-0000-0000-0000-000000000b01', 'Mod', NULL, NULL, NULL, 0, 'global', 'world', 0);
INSERT INTO litebans_kicks
  (id, time, uuid, reason, kicked_by_uuid, kicked_by_name, server_scope, server_origin, silent)
VALUES
  (1, 1700002000000, '00000000-0000-0000-0000-000000000a01', 'AFK', '00000000-0000-0000-0000-000000000b01', 'Mod', 'global', 'world', 0),
  (2, 1700002100000, '00000000-0000-0000-0000-000000000a02', 'Spam', NULL, '#console', 'global', 'lobby', 1);
INSERT INTO litebans_history
  (id, date, uuid, name, ip, action, reason, actor_uuid, actor_name, server_scope, server_origin)
VALUES
  (1, 1700003000000, '00000000-0000-0000-0000-000000000a01', 'Alice', '198.51.100.20', 'ban', 'Griefing spawn', '00000000-0000-0000-0000-000000000b01', 'Mod', 'global', 'world'),
  (2, 1700003100000, '00000000-0000-0000-0000-000000000a02', 'Bob', '198.51.100.21', 'mute', 'Caps', NULL, '#console', 'global', 'lobby'),
  (3, 1700003200000, NULL, 'OfflineGuest', NULL, 'kick', 'Unknown target', '00000000-0000-0000-0000-000000000b01', 'Mod', 'global', 'world');
