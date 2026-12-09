-- The Seller's spend alarm (docs/specs/2026-12-08-exchange-in-light-mode.md
-- R9): when the node was asked to reread because the explorer showed a mined
-- transaction on the trade's lock address that the light wallet did not have,
-- and when the Seller was told (once). Cleared when node and explorer agree
-- again, or the lock is spent or refunded.
ALTER TABLE exchange_light_trades ADD COLUMN alarm_reread_at INTEGER;
ALTER TABLE exchange_light_trades ADD COLUMN alarm_notified_at INTEGER;
