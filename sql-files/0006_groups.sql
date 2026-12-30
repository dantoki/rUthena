-- The number of a group in conf/groups.yml, which says what an account may do.
ALTER TABLE accounts ADD COLUMN group_id INT UNSIGNED NOT NULL DEFAULT 0;
UPDATE accounts SET group_id = 99 WHERE game_master;
ALTER TABLE accounts
    DROP COLUMN game_master,
    -- Asked for by @accinfo and changed by @email.
    ADD COLUMN email VARCHAR(39) NOT NULL DEFAULT '',
    ADD COLUMN last_ip VARCHAR(45) NOT NULL DEFAULT '',
    ADD COLUMN logins INT UNSIGNED NOT NULL DEFAULT 0;
-- Unix time until which one character may not play, for @charban.
ALTER TABLE characters ADD COLUMN banned_until BIGINT UNSIGNED NOT NULL DEFAULT 0;
