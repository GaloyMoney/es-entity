-- Fixture for tests/option_column_lookup.rs: `Option<T>` columns looked up by
-- `find_by` / `list_for`. `locator` has the lana shape (a partial unique index
-- `WHERE locator IS NOT NULL`); `group_id` has a composite index that serves
-- the ordered `list_for` value and NULL arms.
CREATE TABLE lookups (
  id UUID PRIMARY KEY,
  locator VARCHAR DEFAULT NULL,
  group_id UUID DEFAULT NULL,
  created_at TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX idx_lookups_locator ON lookups (locator) WHERE locator IS NOT NULL;
CREATE INDEX idx_lookups_group_id_id ON lookups (group_id, id);

CREATE TABLE lookup_events (
  id UUID NOT NULL REFERENCES lookups(id),
  sequence INT NOT NULL,
  event_type VARCHAR NOT NULL,
  event JSONB NOT NULL,
  context JSONB DEFAULT NULL,
  recorded_at TIMESTAMPTZ NOT NULL,
  UNIQUE(id, sequence)
);
