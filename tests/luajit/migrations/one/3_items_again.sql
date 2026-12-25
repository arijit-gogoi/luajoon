-- no-transaction
PRAGMA foreign_keys = OFF;
BEGIN;
CREATE TABLE new_items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, count INTEGER NOT NULL DEFAULT 1, color TEXT REFERENCES colors);
INSERT INTO new_items (id, name, count) SELECT id, name, count FROM items;
DROP TABLE items;
ALTER TABLE new_items RENAME TO items;
COMMIT;
