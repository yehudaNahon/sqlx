CREATE TABLE post
(
    post_id    UInt32,
    user_id    UInt32,
    content    String,
    created_at DateTime DEFAULT now()
)
ENGINE = MergeTree
ORDER BY post_id;

-- A script can have many statements.
CREATE VIEW post_with_user AS
SELECT post.content AS content, user.username AS username
FROM post
JOIN user USING (user_id);
