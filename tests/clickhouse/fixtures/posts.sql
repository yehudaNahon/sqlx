INSERT INTO post (post_id, user_id, content, created_at)
VALUES (1, 1, 'This new computer is lightning-fast!', now() - INTERVAL 1 HOUR),
       (2, 2, '@alice is a haxxor :(', now() - INTERVAL 30 MINUTE);
