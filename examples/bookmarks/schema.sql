-- Statements that have run can't change. Add new ones at the end.

CREATE TABLE users (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  password TEXT NOT NULL
);

-- `token` is a digest, so that a stolen file doesn't let anyone log in.
CREATE TABLE sessions (
  token TEXT PRIMARY KEY,
  owner INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  expires INTEGER NOT NULL
);

-- `words` is everything that search looks at, in lower case.
CREATE TABLE bookmarks (
  id INTEGER PRIMARY KEY,
  owner INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  url TEXT NOT NULL,
  title TEXT NOT NULL,
  note TEXT NOT NULL,
  words TEXT NOT NULL,
  added INTEGER NOT NULL,
  UNIQUE (owner, url)
);

CREATE INDEX bookmarks_by_age ON bookmarks (owner, added);

CREATE TABLE tags (
  bookmark INTEGER NOT NULL REFERENCES bookmarks (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  PRIMARY KEY (bookmark, name)
);
