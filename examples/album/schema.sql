-- Statements that have run can't change. Add new ones at the end.

-- The pictures themselves are in `Files`, under `name`.
CREATE TABLE pictures (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  width INTEGER NOT NULL,
  height INTEGER NOT NULL
);
