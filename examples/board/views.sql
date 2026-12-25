CREATE VIEW read_cards AS
 SELECT c.target_id,
   -extract(epoch FROM coalesce(
     (SELECT max(e.created_at) FROM card_entries e WHERE (e.target_id, e.card_id) = (c.target_id, c.id)),
     c.created_at
   )) AS sort_key,
   c.id, c.title, c.assignee_id, u.name AS owner, c.stage, c.version,
   coalesce((
     SELECT jsonb_agg(jsonb_build_object('author', a.name, 'text', e.text) ORDER BY e.position, e.id)
     FROM card_entries e JOIN actors a ON a.id = e.author_id
     WHERE (e.target_id, e.card_id) = (c.target_id, c.id)
   ), '[]'::jsonb) AS history
 FROM cards c
 LEFT JOIN actors u ON u.id = c.assignee_id;
