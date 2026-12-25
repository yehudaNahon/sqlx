CREATE TABLE user
(
    user_id  UInt32,
    username String
)
ENGINE = MergeTree
ORDER BY user_id;
