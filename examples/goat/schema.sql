-- Statements that have run can't change. Add new ones at the end.

-- `id` is a digest of the learner's cookie, and `state` is JSON; see lesson.joon.
CREATE TABLE learners (
  id TEXT PRIMARY KEY,
  state TEXT NOT NULL
);
