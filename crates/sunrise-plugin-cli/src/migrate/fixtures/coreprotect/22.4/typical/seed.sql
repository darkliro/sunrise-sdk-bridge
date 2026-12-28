INSERT INTO co_version (version) VALUES (22);
INSERT INTO co_world (id, world) VALUES (1, 'world'), (2, 'minecraft:the_nether');
INSERT INTO co_user (id, uuid, user) VALUES
  (1, '00000000-0000-0000-0000-000000000901', 'Alice'),
  (2, NULL, '#tnt'),
  (3, NULL, 'UnknownOne'),
  (4, '00000000-0000-0000-0000-000000000902', 'Bob');
INSERT INTO co_material_map (id, material) VALUES
  (1, 'STONE'),
  (2, 'minecraft:oak_stairs'),
  (3, 'minecraft:chest'),
  (4, 'minecraft:diamond'),
  (5, 'mod:custom_block');
INSERT INTO co_block
  (row, time, user, wid, x, y, z, type, data, meta, blockdata, action, rolled_back)
VALUES
  (1, 1700000000, 1, 1, 10, 64, 20, 1, 0, NULL, NULL, 0, 0),
  (2, 1700000001, 1, 2, 10, 64, 20, 2, 0, 'half=bottom,facing=north', NULL, 1, 0),
  (3, 1700000002, 2, 2, -5, 70, 8, 3, 0, NULL, X'0A000000', 2, 1),
  (4, 1700000003, 3, 1, 0, 100, 0, 1, 0, NULL, NULL, 0, 0),
  (5, 1700000004, 4, 2, 1, 2, 3, 2, 0, 'waterlogged=true,facing=east', NULL, 1, 0),
  (6, 1700000005, 1, 1, 10, 64, 20, 1, 0, NULL, NULL, 1, 1);
INSERT INTO co_container
  (row, time, user, wid, x, y, z, type, data, amount, metadata, action, rolled_back)
VALUES
  (1, 1710000000, 1, 1, 3, 65, 4, 3, 0, 4, X'0A000000', 1, 0),
  (2, 1710000001, 4, 2, 3, 65, 4, 4, 0, 2, NULL, 0, 0),
  (3, 1710000002, 1, 1, 3, 65, 4, 4, 0, 1, NULL, 1, 1);
INSERT INTO co_chat
  (row, time, user, wid, x, y, z, message)
VALUES
  (1, 1720000000, 1, 1, 0, 64, 0, 'Hello world'),
  (2, 1720000001, 2, 2, 1, 2, 3, '#tnt test');
INSERT INTO co_command
  (row, time, user, wid, x, y, z, message)
VALUES
  (1, 1730000000, 1, 1, 0, 64, 0, '/home spawn'),
  (2, 1730000001, 4, 1, 0, 64, 0, '/tp 0 64 0');
INSERT INTO co_session
  (row, time, user, wid, x, y, z, action, rolled_back)
VALUES
  (1, 1740000000, 1, 1, 0, 64, 0, 0, 0),
  (2, 1740000001, 4, 1, 0, 64, 0, 1, 0),
  (3, 1740000002, 1, 1, 0, 64, 0, 0, 1);
