-- What newer clients keep on the server over HTTP: emblems of guilds, and
-- settings of accounts, characters and their shops.
CREATE TABLE web_data (
    kind         VARCHAR(10)      NOT NULL,
    -- The account, or the guild of an emblem.
    owner        INT UNSIGNED     NOT NULL,
    character_id INT UNSIGNED     NOT NULL DEFAULT 0,
    number       TINYINT UNSIGNED NOT NULL DEFAULT 0,
    version      INT UNSIGNED     NOT NULL DEFAULT 1,
    data         MEDIUMBLOB       NOT NULL,
    PRIMARY KEY (kind, owner, character_id, number)
) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4;
