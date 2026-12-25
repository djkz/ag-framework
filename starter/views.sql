CREATE VIEW read_tasks AS
  SELECT target_id, 0 AS sort_key, id, done, version FROM tasks;
