CREATE TABLE bills (
  id INTEGER PRIMARY KEY,
  due DATE NOT NULL,
  paid TIMESTAMP,
  made TIMESTAMP NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  total TEXT NOT NULL,
  told TEXT
);
