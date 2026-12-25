CREATE TABLE posts (
  id SERIAL PRIMARY KEY,
  author BIGINT NOT NULL REFERENCES users ON DELETE CASCADE,
  title TEXT NOT NULL CHECK (length(title) <= 40),
  price NUMERIC(10, 2),
  meta JSONB
);
