CREATE DATABASE IF NOT EXISTS sqlx;

CREATE TABLE sqlx.tweet
(
    id         UInt64,
    created_at DateTime DEFAULT now(),
    text       String,
    owner_id   Nullable(UInt64)
)
ENGINE = MergeTree
ORDER BY id;

INSERT INTO sqlx.tweet (id, text, owner_id) VALUES (1, '#sqlx is pretty cool!', 1);

CREATE TABLE sqlx.products
(
    product_no Int32,
    name       Nullable(String),
    price      Decimal(10, 2),
    CONSTRAINT price_is_positive CHECK price > 0
)
ENGINE = MergeTree
ORDER BY product_no;

CREATE USER no_password IDENTIFIED WITH no_password;
GRANT SELECT ON sqlx.* TO no_password;

CREATE USER read_only IDENTIFIED WITH plaintext_password BY 'password' SETTINGS readonly = 1;
GRANT SELECT ON sqlx.* TO read_only;

-- The common name of `certs/client.crt` is `postgres`.
CREATE USER client_certificate IDENTIFIED WITH ssl_certificate CN 'postgres';
GRANT SELECT ON sqlx.* TO client_certificate;
