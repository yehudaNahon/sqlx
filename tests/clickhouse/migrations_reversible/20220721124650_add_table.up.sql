CREATE TABLE migrations_reversible_test (
    some_id Int64,
    some_payload Int64
)
ENGINE = MergeTree
ORDER BY some_id;

INSERT INTO migrations_reversible_test (some_id, some_payload)
VALUES (1, 100);
