-- Browser device management includes services. Personal native discovery
-- and readmission follow only native_directory, even for the same owner.
CREATE TABLE IF NOT EXISTS service_directory (
  link TEXT NOT NULL REFERENCES recovery_enrollments(link),
  genesis TEXT NOT NULL, account TEXT NOT NULL,
  PRIMARY KEY (link, genesis, account)
);
