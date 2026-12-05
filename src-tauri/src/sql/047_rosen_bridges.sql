-- One row per Rosen bridge draft: where the locked HNS goes and the fees its
-- payload declares, so the confirmation and the status read them back. Goes
-- with its draft (an unsent draft deleted, a profile deleted).
CREATE TABLE rosen_bridges (
    draft_id TEXT PRIMARY KEY REFERENCES wallet_tx_drafts(id) ON DELETE CASCADE,
    wallet_profile_id TEXT NOT NULL,
    target TEXT NOT NULL,
    to_address TEXT NOT NULL,
    amount_doos INTEGER NOT NULL,
    bridge_fee_doos INTEGER NOT NULL,
    network_fee_doos INTEGER NOT NULL,
    txid TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
