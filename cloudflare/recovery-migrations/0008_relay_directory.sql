-- Routing only. Keep the hint after a cut so an older registration can
-- never override the linked directory's decision for the same endpoint.
CREATE TABLE IF NOT EXISTS relay_directory (
  endpoint TEXT NOT NULL,
  genesis TEXT NOT NULL, account TEXT NOT NULL,
  link TEXT NOT NULL REFERENCES recovery_enrollments(link),
  PRIMARY KEY (endpoint, genesis, account, link)
);
