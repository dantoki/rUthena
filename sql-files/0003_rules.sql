-- What rAthena's rules keep about items, for each place an item can be in.
ALTER TABLE inventory
    ADD COLUMN grade   TINYINT UNSIGNED NOT NULL DEFAULT 0,
    ADD COLUMN bound   TINYINT UNSIGNED NOT NULL DEFAULT 0,
    -- Unix time; zero for items that stay.
    ADD COLUMN expires INT UNSIGNED     NOT NULL DEFAULT 0,
    ADD COLUMN serial  BIGINT UNSIGNED  NOT NULL DEFAULT 0,
    -- Up to five random options as `id:value:parameter`, separated by commas.
    ADD COLUMN options VARCHAR(100)     NOT NULL DEFAULT '';

CREATE TABLE cart LIKE inventory;
ALTER TABLE cart
    ADD CONSTRAINT cart_character FOREIGN KEY (character_id) REFERENCES characters (id) ON DELETE CASCADE;

CREATE TABLE storage LIKE inventory;
ALTER TABLE storage CHANGE COLUMN character_id account_id INT UNSIGNED NOT NULL;
ALTER TABLE storage
    ADD CONSTRAINT storage_account FOREIGN KEY (account_id) REFERENCES accounts (id) ON DELETE CASCADE;

CREATE TABLE skills (
    character_id INT UNSIGNED      NOT NULL,
    skill        SMALLINT UNSIGNED NOT NULL,
    level        TINYINT UNSIGNED  NOT NULL,
    -- How it was learned (SKILL_FLAG_*).
    flag         TINYINT UNSIGNED  NOT NULL DEFAULT 0,
    PRIMARY KEY (character_id, skill),
    CONSTRAINT skill_character FOREIGN KEY (character_id) REFERENCES characters (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;

ALTER TABLE characters
    ADD COLUMN party   INT UNSIGNED NOT NULL DEFAULT 0,
    ADD COLUMN guild   INT UNSIGNED NOT NULL DEFAULT 0,
    ADD COLUMN options INT UNSIGNED NOT NULL DEFAULT 0,
    -- Status effects, cooldowns, hotkeys, friends and the like, as JSON.
    ADD COLUMN extra   MEDIUMTEXT   NOT NULL DEFAULT '{}',
    -- Unix time from when on the character may be deleted; zero if not asked for.
    ADD COLUMN deletes INT UNSIGNED NOT NULL DEFAULT 0;

-- Parties, guilds, castles, pets, letters and more, as JSON.
CREATE TABLE records (
    kind VARCHAR(20)  NOT NULL,
    id   INT UNSIGNED NOT NULL,
    data MEDIUMTEXT   NOT NULL,
    PRIMARY KEY (kind, id)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;
