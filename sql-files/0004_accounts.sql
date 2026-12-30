ALTER TABLE accounts
    -- Unix time; zero when not banned for a time. `blocked` is for good.
    ADD COLUMN banned_until BIGINT UNSIGNED  NOT NULL DEFAULT 0,
    -- The four digits asked for at character selection, hashed like the password.
    ADD COLUMN pin_hash     VARCHAR(255)     NULL,
    ADD COLUMN pin_failures INT UNSIGNED     NOT NULL DEFAULT 0,
    -- YYMMDD, asked for when a character is deleted.
    ADD COLUMN birth_date   CHAR(6)          NOT NULL DEFAULT '000000';
