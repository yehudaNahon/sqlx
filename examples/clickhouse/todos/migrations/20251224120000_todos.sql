CREATE TABLE IF NOT EXISTS todos
(
    id          UUID,
    description String,
    done        Bool DEFAULT false,
    revision    UInt32 DEFAULT 0
)
ENGINE = ReplacingMergeTree(revision)
ORDER BY id;
