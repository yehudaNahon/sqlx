ALTER TABLE migrations_reversible_test
UPDATE some_payload = some_payload + 1 WHERE true
SETTINGS mutations_sync = 1;
