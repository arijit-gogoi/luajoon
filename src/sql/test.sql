-- The tables for queries.txt.
CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT UNIQUE, age INTEGER, admin BOOLEAN NOT NULL DEFAULT 0, score REAL);
CREATE TABLE posts (id INTEGER PRIMARY KEY, author INTEGER NOT NULL REFERENCES users(id), title TEXT NOT NULL, body TEXT, at INTEGER NOT NULL DEFAULT (unixepoch()), parent INTEGER REFERENCES posts(id));
CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT) WITHOUT ROWID;
CREATE TABLE empty (id INTEGER PRIMARY KEY, a TEXT NOT NULL, n INTEGER NOT NULL);
CREATE VIEW authors AS SELECT u.id, u.name, count(p.id) AS posts FROM users u LEFT JOIN posts p ON p.author = u.id GROUP BY u.id;
INSERT INTO users (name, email, age, admin, score) VALUES ('Ann','a@x',30,1,1.5),('Bob',NULL,NULL,0,NULL),('Cy','c@x',9,0,0);
INSERT INTO posts (author,title,body,at,parent) VALUES (1,'one','b',5,NULL),(1,'two',NULL,6,1),(3,'three','x',7,2);
INSERT INTO kv VALUES ('a','1'),('b',NULL);

-- Other ways to write a schema.
create table if not exists "Order" ("group" text not null, qty int not null check (qty > 0 and length("group") < 9), price numeric(10,2), made text default current_timestamp, total real generated always as (qty * price) stored, constraint u unique ("group", qty));
CREATE UNIQUE INDEX IF NOT EXISTS oi ON "Order" ("group" COLLATE NOCASE DESC, lower("group")) WHERE qty > 1;
/* gone soon */ CREATE TABLE tmp (a, b VARCHAR(20) NOT NULL DEFAULT ('x' || 'y'), c TEXT COLLATE NOCASE);
ALTER TABLE tmp RENAME COLUMN a TO aa;
ALTER TABLE tmp RENAME TO tmp2;
ALTER TABLE tmp2 DROP COLUMN c;
ALTER TABLE tmp2 ADD COLUMN d INTEGER REFERENCES child(id) ON UPDATE SET NULL DEFERRABLE INITIALLY DEFERRED;
CREATE TABLE child (id INTEGER PRIMARY KEY AUTOINCREMENT, p TEXT, q INTEGER, FOREIGN KEY (p, q) REFERENCES "Order" ("group", qty) ON DELETE CASCADE);
CREATE TABLE gone (x INTEGER); DROP TABLE gone; DROP INDEX oi;
CREATE TABLE strict_one (id INTEGER NOT NULL, name TEXT NOT NULL, flag BOOLEAN, PRIMARY KEY (id));
CREATE VIEW v (a, b) AS SELECT qty, total FROM "Order";
INSERT INTO "Order" ("group", qty, price) VALUES ('a', 2, 1.5), ('b', 3, NULL);
UPDATE "Order" SET qty = 4 WHERE "group" = 'b';

-- Columns with a few texts.
CREATE TABLE links (id INTEGER PRIMARY KEY, status TEXT NOT NULL DEFAULT 'unread' CHECK (status IN ('unread', 'it''s done')), kind TEXT CHECK (kind IN ('page', 'video') AND length(kind) > 1), level INTEGER CHECK (level IN (1, 2)), loose TEXT COLLATE NOCASE CHECK (loose IN ('a')), looser TEXT CHECK (looser COLLATE NOCASE IN ('a')), other TEXT CHECK (other NOT IN ('a')), either TEXT, some TEXT CHECK (some IS NULL OR some IN ('x')), made TEXT GENERATED ALWAYS AS (status IN ('a', 'b')), CHECK (either IN ('l', 'r')));
ALTER TABLE links ADD COLUMN later TEXT CHECK (later IN ('q'));
INSERT INTO links (kind) VALUES ('page');

-- Dates and times, which are text.
CREATE TABLE bills (id INTEGER PRIMARY KEY, due DATE NOT NULL DEFAULT CURRENT_DATE, paid TIMESTAMP, made DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')));
INSERT INTO bills (due, paid) VALUES ('2026-12-24', '2026-12-24T21:31:52.000Z');
