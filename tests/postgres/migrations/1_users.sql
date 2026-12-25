-- Who writes and reads.
CREATE TYPE mood AS ENUM ('happy', 'sad');

CREATE TABLE users (
  id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  email TEXT NOT NULL UNIQUE,
  mood mood NOT NULL DEFAULT 'happy',
  tags TEXT[] NOT NULL DEFAULT '{}',
  born DATE,
  joined TIMESTAMPTZ(3) NOT NULL DEFAULT now(),
  admin BOOLEAN NOT NULL DEFAULT false
);
