-- The tables for admin.joon.
CREATE TABLE writers (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  email TEXT NOT NULL UNIQUE,
  password TEXT NOT NULL,
  legacy TEXT,
  pin TEXT,
  admin BOOLEAN NOT NULL DEFAULT 0,
  born DATE,
  photo BLOB
);
CREATE TABLE sessions (token TEXT PRIMARY KEY, writer INTEGER NOT NULL REFERENCES writers ON DELETE CASCADE, expires TIMESTAMP);
CREATE TABLE posts (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL,
  body TEXT NOT NULL DEFAULT '',
  writer INTEGER REFERENCES writers (id) ON DELETE CASCADE,
  state TEXT NOT NULL DEFAULT 'draft' CHECK (state IN ('draft', 'published')),
  price REAL CHECK (price > 0),
  at TIMESTAMP
);
CREATE TABLE tags (post INTEGER NOT NULL REFERENCES posts (id), name TEXT NOT NULL, note TEXT, PRIMARY KEY (post, name));
CREATE TABLE "Odd ""one""" ("a b" TEXT PRIMARY KEY, "x%y" INTEGER);
CREATE VIEW authors AS SELECT w.name, count(p.id) AS posts FROM writers w LEFT JOIN posts p ON p.writer = w.id GROUP BY w.id;
