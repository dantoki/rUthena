-- A small server with a bit of everything, and with things that cannot be right.
INSERT INTO login (account_id, userid, user_pass, sex, group_id, state, unban_time, expiration_time, lastlogin, birthdate, pincode) VALUES
 (2000000, 'admin', 'secret1', 'M', 99, 0, 0, 0, '2026-12-01 10:00:00', '1990-05-17', '2846'),
 (2000001, 'Player', MD5('secret1'), 'F', 0, 0, 0, 0, NULL, NULL, '2846'),
 (2000002, 'banned', 'x', 'M', 0, 5, 4000000000, 0, NULL, NULL, ''),
 (2000003, 'PLAYER', 'other pass', 'M', 10, 0, 0, 0, NULL, NULL, '12x4'),
 (2000004, 'expired', '', 'M', 0, 0, 0, 1000, NULL, NULL, ''),
 (4294967295, 'toohigh', 'x', 'M', 0, 0, 0, 0, NULL, NULL, '');

INSERT INTO `char` (char_id, account_id, char_num, name, class, base_level, job_level, base_exp, job_exp, zeny, str, agi, vit, `int`, dex, luk, pow, max_hp, hp, max_sp, sp, status_point, skill_point, trait_point, `option`, manner, party_id, guild_id, pet_id, homun_id, elemental_id, hair, hair_color, clothes_color, last_map, last_x, last_y, save_map, save_x, save_y, partner_id, fame, delete_date, uniqueitem_counter, sex, clan_id, show_equip, last_login) VALUES
 (150000, 2000000, 0, 'Master Smith', 10, 99, 50, 1234567890123, 77, 2147483647, 99, 1, 1, 1, 80, 1, 0, 9000, 8000, 300, 200, 5, 3, 0, 8, -5, 7, 3, 21, 0, 0, 5, 2, 1, 'prontera', 156, 191, 'geffen', 119, 59, 150001, 900, 0, 17, 'M', 1, 1, '2026-12-01 10:00:00'),
 (150001, 2000001, 2, 'Second', 18, 60, 40, 5, 6, 4294967295, 9, 9, 9, 300, 9, 9, 0, 4294967295, 500, 100, 100, 70000, 0, 0, 0, 0, 7, 3, 0, 31, 0, 3, 1, 0, 'prontera', 156, 192, 'nowhere', 1, 1, 150000, 50, 1900000000, 0, 'F', 9, 0, NULL),
 (150002, 2000001, 2, 'Same Place', 9999, 1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1, 0, 40, 0, 11, 11, 0, 0, 0, 0, 0, 99, 3, 77, 0, 0, 1, 0, 0, 'old_custom', 1, 1, 'prontera', 1, 1, 0, 0, 0, 0, 'F', 0, 0, NULL),
 (150003, 2000003, 0, 'Zoë', 0, 1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1, 0, 40, 40, 11, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 'prontera', 1, 1, 'prontera', 1, 1, 0, 0, 0, 0, 'M', 0, 0, NULL),
 (150004, 1999999, 0, 'Nobodys', 0, 1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1, 0, 40, 40, 11, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 'prontera', 1, 1, 'prontera', 1, 1, 0, 0, 0, 0, 'M', 0, 0, NULL);

INSERT INTO inventory (char_id, nameid, amount, equip, identify, refine, attribute, card0, card1, card2, card3, option_id0, option_val0, option_parm0, expire_time, bound, unique_id, enchantgrade) VALUES
 (150000, 1201, 1, 2, 1, 7, 0, 4001, 0, 0, 4002, 1, -50, 3, 0, 4, 644245094400017, 2),
 (150000, 501, 40000, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
 (150000, 2301, 1, 16, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2000000000, 0, 0, 0),
 (150001, 4000000000, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
 (149999, 501, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
-- More than fit.
INSERT INTO inventory (char_id, nameid, amount, identify) SELECT 150001, 1201, 1, 1 FROM information_schema.collations LIMIT 100;
INSERT INTO cart_inventory (char_id, nameid, amount, identify) VALUES (150000, 502, 12, 1);
INSERT INTO storage (account_id, nameid, amount, identify, card0) VALUES (2000000, 909, 500, 1, 0), (2000002, 4001, 2, 1, 0);

INSERT INTO skill (char_id, id, lv, flag) VALUES (150000, 1, 9, 0), (150000, 110, 5, 0), (150000, 142, 1, 3), (150000, 5, 0, 0);
INSERT INTO quest (char_id, quest_id, state, time, count1) VALUES (150000, 1000, '2', 0, 0), (150000, 60001, '1', 1999999999, 12);
INSERT INTO hotkey (char_id, hotkey, type, itemskill_id, skill_lvl) VALUES (150000, 0, 1, 110, 5), (150000, 3, 0, 501, 0), (150000, 200, 0, 501, 0);
INSERT INTO memo (char_id, map, x, y) VALUES (150000, 'geffen', 100, 101);
INSERT INTO friends (char_id, friend_id) VALUES (150000, 150001), (150000, 149999), (150001, 150000);
INSERT INTO sc_data (account_id, char_id, type, tick, val1, val2, val3, val4) VALUES (2000000, 150000, 12, 600000, 10, 0, 0, 0);
INSERT INTO skillcooldown (account_id, char_id, skill, tick) VALUES (2000000, 150000, 110, 60000);
INSERT INTO bonus_script (char_id, script, tick, flag, type, icon) VALUES (150000, 'bonus bStr,5;', 900000, 0, 0, -1);

INSERT INTO char_reg_num (char_id, `key`, `index`, value) VALUES (150000, 'my_quest', 0, 5), (150000, 'my_list', 7, -9), (150000, '#wrong', 0, 1);
INSERT INTO char_reg_str (char_id, `key`, `index`, value) VALUES (150000, 'my_name$', 0, 'it''s "me"');
INSERT INTO acc_reg_num (account_id, `key`, `index`, value) VALUES (2000000, '#CASHPOINTS', 0, 1500), (2000000, '#BANKVAULT', 0, 2000000000), (2000002, '#KAFRAPOINTS', 0, 3);
INSERT INTO global_acc_reg_num (account_id, `key`, `index`, value) VALUES (2000000, '##votes', 0, 8);
INSERT INTO global_acc_reg_str (account_id, `key`, `index`, value) VALUES (2000000, '##mail$', 0, 'a@b');
INSERT INTO mapreg (varname, `index`, value) VALUES ('$event', 0, '42'), ('$winner$', 3, 'Second');

INSERT INTO party (party_id, name, exp, item, leader_id, leader_char) VALUES (7, 'Friends', 1, 2, 2000000, 150000), (8, 'Empty', 0, 0, 0, 0);
INSERT INTO guild (guild_id, name, char_id, master, guild_lv, max_member, average_lv, exp, next_exp, skill_point, mes1, mes2, emblem_len, emblem_id, emblem_data, last_master_change) VALUES
 (3, 'Smiths', 150000, 'Master Smith', 5, 22, 80, 999999999999, 5, 2, 'Welcome', 'Be nice', 6, 4, '789c00ff0041', '2026-01-01 00:00:00'),
 (4, 'Ghosts', 1, 'Gone', 1, 16, 1, 0, 0, 0, '', '', 0, 0, '', NULL);
INSERT INTO guild_member (guild_id, char_id, exp, position) VALUES (3, 150001, 10, 1), (3, 150000, 20, 0);
INSERT INTO guild_position (guild_id, position, name, mode, exp_mode) VALUES (3, 0, 'Boss', 273, 0), (3, 1, 'Helper', 1, 10);
INSERT INTO guild_skill (guild_id, id, lv) VALUES (3, 10000, 1), (3, 10004, 2), (3, 10016, 5);
INSERT INTO guild_alliance (guild_id, opposition, alliance_id, name) VALUES (3, 0, 4, 'Ghosts');
INSERT INTO guild_expulsion (guild_id, account_id, name, mes, char_id) VALUES (3, 2000009, 'Thief', 'stole', 149999);
INSERT INTO guild_storage (guild_id, nameid, amount, identify, refine) VALUES (3, 1201, 1, 1, 4), (3, 501, 100, 1, 0), (4, 501, 9, 1, 0);
INSERT INTO guild_castle (castle_id, guild_id, economy, defense, visibleC, visibleG0) VALUES (0, 3, 30, 20, 1, 1), (1, 4, 1, 1, 0, 0);

INSERT INTO pet (pet_id, class, name, account_id, char_id, level, egg_id, equip, intimate, hungry, incubate) VALUES (21, 1002, 'Poring', 2000000, 150000, 1, 9001, 0, 700, 80, 0), (22, 1002, 'In Egg', 0, 0, 1, 9001, 0, 250, 100, 1);
INSERT INTO homunculus (homun_id, char_id, class, name, level, exp, intimacy, hunger, str, hp, max_hp, sp, max_sp, vaporize) VALUES (31, 150001, 6001, 'Lif', 10, 5000000000, 900, 50, 200, 100, 200, 50, 60, 1);
INSERT INTO skill_homunculus (homun_id, id, lv) VALUES (31, 8001, 3);
INSERT INTO mercenary (mer_id, char_id, class, hp, sp, kill_counter, life_time) VALUES (41, 150000, 6017, 100, 50, 3, 900000);
INSERT INTO mercenary_owner (char_id, merc_id, arch_calls, arch_faith) VALUES (150000, 41, 2, 9);
INSERT INTO elemental (ele_id, char_id, class, mode, hp, sp, max_hp, max_sp, life_time) VALUES (51, 149999, 2114, 1, 1, 1, 1, 1, 5);
INSERT INTO achievement (char_id, id, count1, completed) VALUES (150000, 110001, 1, '2026-02-03 04:05:06'), (150000, 200000, 4, NULL);

INSERT INTO mail (id, send_name, send_id, dest_name, dest_id, title, message, time, status, zeny, type) VALUES
 (9000000000, 'Second', 150001, 'Master Smith', 150000, 'Hello', 'Here is\nyour knife', UNIX_TIMESTAMP(), 0, 500, 0),
 (9000000001, 'Second', 150001, 'Gone', 149999, 'Lost', '', UNIX_TIMESTAMP(), 0, 7, 0);
INSERT INTO mail_attachments (id, `index`, nameid, amount, refine, identify) VALUES (9000000000, 0, 1201, 1, 3, 1), (9000000000, 1, 501, 5, 0, 1);
INSERT INTO auction (seller_id, seller_name, price, buynow, hours, nameid) VALUES (150000, 'Master Smith', 300, 900, 4, 1201);

INSERT INTO guild_emblems VALUES ('World', 3, 'BMP', x'424d00ff', 4), ('World', 4, 'GIF', 'GIF89a', 1);
INSERT INTO user_configs VALUES ('World', 2000000, '{"keys":[1]}'), ('World', 2000009, '{}');
INSERT INTO char_configs VALUES ('World', 2000000, 150000, '{"a":1}'), ('World', 2000000, 150001, '{"not":"owned"}');
INSERT INTO merchant_configs VALUES ('World', 2000000, 150000, 1, '{"shop":2}'), ('World', 2000000, 150000, 2, 'damaged');
INSERT INTO sales VALUES (512, NOW(), NOW() + INTERVAL 5 DAY, 30), (513, NOW() - INTERVAL 5 DAY, NOW() - INTERVAL 1 DAY, 3);
