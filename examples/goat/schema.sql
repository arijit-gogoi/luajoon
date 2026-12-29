-- Statements that have run can't change. Add new ones at the end.

-- `id` is a digest of the learner's cookie, and `state` is JSON; see lesson.joon.
CREATE TABLE learners (
  id TEXT PRIMARY KEY,
  state TEXT NOT NULL
);

-- One place for each learner and lesson, once there were two lessons.
CREATE TABLE places (
  learner TEXT NOT NULL,
  lesson TEXT NOT NULL,
  state TEXT NOT NULL,
  PRIMARY KEY (learner, lesson)
);
INSERT INTO places (learner, lesson, state) SELECT id, 'planks', state FROM learners;
DROP TABLE learners;
