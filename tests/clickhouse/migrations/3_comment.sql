CREATE TABLE comment
(
    comment_id UInt32,
    post_id    UInt32,
    user_id    UInt32,
    content    String,
    created_at DateTime DEFAULT now()
)
ENGINE = MergeTree
ORDER BY (post_id, comment_id);
