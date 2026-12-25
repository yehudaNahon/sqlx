INSERT INTO comment (comment_id, post_id, user_id, content, created_at)
VALUES (1, 1, 2, 'lol bet ur still bad, 1v1 me', now() - INTERVAL 50 MINUTE),
       (2, 1, 1, 'you''re on!', now() - INTERVAL 45 MINUTE),
       (3, 2, 1, 'lol you''re just mad you lost :P', now() - INTERVAL 15 MINUTE);
