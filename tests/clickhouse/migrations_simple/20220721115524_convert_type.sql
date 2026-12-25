-- Perform a tricky conversion of the payload.
--
-- This script will only succeed once and will fail if executed twice.

ALTER TABLE migrations_simple_test
ADD COLUMN some_payload_tmp String;

-- This fails if `some_payload` is already a string column.
ALTER TABLE migrations_simple_test
UPDATE some_payload_tmp = concat(toString(some_payload + 10), '_suffix') WHERE true
SETTINGS mutations_sync = 1;

ALTER TABLE migrations_simple_test
DROP COLUMN some_payload;

ALTER TABLE migrations_simple_test
RENAME COLUMN some_payload_tmp TO some_payload;
