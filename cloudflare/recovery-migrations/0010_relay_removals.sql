-- A hint can outlive a failed commit or a change of projection. Only
-- the observer's current confirmed directory can establish a removal.
CREATE TABLE IF NOT EXISTS relay_removals (
  genesis TEXT NOT NULL,
  account TEXT NOT NULL,
  observer TEXT NOT NULL,
  PRIMARY KEY (genesis, account, observer)
);
