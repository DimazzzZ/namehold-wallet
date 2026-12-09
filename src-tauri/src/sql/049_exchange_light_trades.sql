-- The exchange in light mode (docs/specs/2026-12-08-exchange-in-light-mode.md):
-- when a trade's HNS lock address became a watched lock in the profile's
-- light wallet (R3), and when the node reread the chain for a trade whose
-- address was added late (R4, once per trade). Full-node trades have no row.
CREATE TABLE IF NOT EXISTS exchange_light_trades (
    profile_id  TEXT NOT NULL,
    trade_id    TEXT NOT NULL,
    watched_at  INTEGER,
    reread_at   INTEGER,
    PRIMARY KEY (profile_id, trade_id)
);
