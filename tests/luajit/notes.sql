-- The tables for database.joon.
CREATE TABLE notes (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL,
  about TEXT,
  done BOOLEAN NOT NULL DEFAULT 0,
  stars INTEGER NOT NULL DEFAULT 0 CHECK (stars BETWEEN 0 AND 5)
);
CREATE TABLE tags (
  note INTEGER NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  PRIMARY KEY (note, name)
) WITHOUT ROWID;
CREATE INDEX tags_by_name ON tags (name);
CREATE VIEW open_notes AS SELECT id, title FROM notes WHERE NOT done;

ALTER TABLE notes ADD COLUMN color TEXT NOT NULL DEFAULT 'it''s "blue"';
INSERT INTO notes (title, about) VALUES ('Welcome', 'line one
line two');
