-- Each network has its own explorer (spec 2026-12-10 R4).
--
-- `explorer_api_url` and `explorer_fallback_url` were one pair for the whole
-- app; the Settings page showed and saved them while a wallet was active, so
-- an existing pair moves to the network of the profile active now (mainnet
-- when none is). The HNSFans URLs are mainnet's whichever profile is active.
-- A network key already there is kept. The app-wide keys are then removed:
-- nothing reads them any more.
INSERT OR IGNORE INTO settings (key, value)
SELECT s.key || '.' || CASE
         WHEN rtrim(trim(s.value), '/') IN ('https://api.hnsfans.com', 'https://e.hnsfans.com')
           THEN 'main'
         ELSE COALESCE(
           (SELECT CASE p.network WHEN 'mainnet' THEN 'main' ELSE p.network END
              FROM wallet_profiles p
             WHERE p.id = (SELECT value FROM settings WHERE key = 'active_wallet_profile_id')),
           'main')
       END,
       trim(s.value)
  FROM settings s
 WHERE s.key IN ('explorer_api_url', 'explorer_fallback_url')
   AND trim(s.value) <> '';

DELETE FROM settings WHERE key IN ('explorer_api_url', 'explorer_fallback_url');
