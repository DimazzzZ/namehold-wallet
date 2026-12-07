-- HNSFans moved its explorer API from `https://e.hnsfans.com/api/...` to
-- `https://api.hnsfans.com/...`; the old host now answers every API path with
-- the explorer's HTML page. A saved HNSFans URL is moved to the new host so
-- explorer reads work again. Any other URL is the user's and stays as it is.
UPDATE settings
   SET value = 'https://api.hnsfans.com'
 WHERE key IN ('explorer_api_url', 'explorer_fallback_url', 'external_read_api_url')
   AND rtrim(trim(value), '/') IN ('https://e.hnsfans.com', 'https://hnsfans.com');
