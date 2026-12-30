ALTER TABLE accounts ADD COLUMN game_master BOOLEAN NOT NULL DEFAULT FALSE;

-- Where the character returns to after dying. Empty means the start map.
ALTER TABLE characters
    ADD COLUMN home_map VARCHAR(11)       NOT NULL DEFAULT '',
    ADD COLUMN home_x   SMALLINT UNSIGNED NOT NULL DEFAULT 0,
    ADD COLUMN home_y   SMALLINT UNSIGNED NOT NULL DEFAULT 0;

CREATE TABLE inventory (
    character_id INT UNSIGNED      NOT NULL,
    slot         SMALLINT UNSIGNED NOT NULL,
    item         INT UNSIGNED      NOT NULL,
    amount       SMALLINT UNSIGNED NOT NULL,
    worn         INT UNSIGNED      NOT NULL DEFAULT 0,
    identified   BOOLEAN           NOT NULL DEFAULT TRUE,
    damaged      BOOLEAN           NOT NULL DEFAULT FALSE,
    refine       TINYINT UNSIGNED  NOT NULL DEFAULT 0,
    card1        INT UNSIGNED      NOT NULL DEFAULT 0,
    card2        INT UNSIGNED      NOT NULL DEFAULT 0,
    card3        INT UNSIGNED      NOT NULL DEFAULT 0,
    card4        INT UNSIGNED      NOT NULL DEFAULT 0,
    PRIMARY KEY (character_id, slot),
    KEY inventory_item (item),
    CONSTRAINT inventory_character FOREIGN KEY (character_id) REFERENCES characters (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;

CREATE TABLE quests (
    character_id INT UNSIGNED     NOT NULL,
    quest        INT UNSIGNED     NOT NULL,
    state        TINYINT UNSIGNED NOT NULL,
    -- Unix time; zero without a limit.
    ends         INT UNSIGNED     NOT NULL,
    -- Monsters killed for each goal, separated by commas.
    counts       VARCHAR(100)     NOT NULL,
    PRIMARY KEY (character_id, quest),
    CONSTRAINT quest_character FOREIGN KEY (character_id) REFERENCES characters (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;

-- Script variables. Exactly one of `number` and `text` is set.
CREATE TABLE character_variables (
    owner  INT UNSIGNED NOT NULL,
    name   VARCHAR(100) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    idx    INT UNSIGNED NOT NULL,
    number BIGINT       NULL,
    text   MEDIUMTEXT   NULL,
    PRIMARY KEY (owner, name, idx),
    CONSTRAINT variable_character FOREIGN KEY (owner) REFERENCES characters (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;

CREATE TABLE account_variables (
    owner  INT UNSIGNED NOT NULL,
    name   VARCHAR(100) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    idx    INT UNSIGNED NOT NULL,
    number BIGINT       NULL,
    text   MEDIUMTEXT   NULL,
    PRIMARY KEY (owner, name, idx),
    CONSTRAINT variable_account FOREIGN KEY (owner) REFERENCES accounts (id) ON DELETE CASCADE
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;

-- `owner` is always 0.
CREATE TABLE server_variables (
    owner  INT UNSIGNED NOT NULL,
    name   VARCHAR(100) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    idx    INT UNSIGNED NOT NULL,
    number BIGINT       NULL,
    text   MEDIUMTEXT   NULL,
    PRIMARY KEY (owner, name, idx)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;
