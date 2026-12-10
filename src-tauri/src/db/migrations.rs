use rusqlite::Connection;

const MIGRATIONS: &[(&str, &str)] = &[
    ("001", include_str!("../sql/001_initial.sql")),
    ("002", include_str!("../sql/002_hsd_prefix.sql")),
    ("003", include_str!("../sql/003_provider_modes.sql")),
    ("004", include_str!("../sql/004_wallet_addresses.sql")),
    ("005", include_str!("../sql/005_fix_hnsfans_api_url.sql")),
    (
        "006",
        include_str!("../sql/006_noncustodial_wallet_profiles.sql"),
    ),
    (
        "007",
        include_str!("../sql/007_noncustodial_chain_cache.sql"),
    ),
    (
        "008",
        include_str!("../sql/008_noncustodial_name_state.sql"),
    ),
    ("009", include_str!("../sql/009_node_rpc_settings.sql")),
    ("010", include_str!("../sql/010_drop_legacy_settings.sql")),
    ("011", include_str!("../sql/011_hsd_data_dir.sql")),
    ("012", include_str!("../sql/012_tx_draft_confirmations.sql")),
    ("013", include_str!("../sql/013_owner_address.sql")),
    ("014", include_str!("../sql/014_reveal_end_height.sql")),
    ("015", include_str!("../sql/015_coin_reservation.sql")),
    ("016", include_str!("../sql/016_last_explorer_sync_at.sql")),
    ("017", include_str!("../sql/017_backfill_bid_txids.sql")),
    ("018", include_str!("../sql/018_name_bid_index.sql")),
    (
        "019",
        include_str!("../sql/019_namebase_cookie_at_rest.sql"),
    ),
    ("020", include_str!("../sql/020_namebase_history.sql")),
    ("021", include_str!("../sql/021_sync_locks.sql")),
    ("022", include_str!("../sql/022_watchlist.sql")),
    ("023", include_str!("../sql/023_paid_swap_offers.sql")),
    ("024", include_str!("../sql/024_watchlist_tags.sql")),
    ("025", include_str!("../sql/025_watched_name_states.sql")),
    (
        "026",
        include_str!("../sql/026_ledger_hardware_profiles.sql"),
    ),
    ("027", include_str!("../sql/027_profile_settings.sql")),
    (
        "028",
        include_str!("../sql/028_chain_scan_network_scope.sql"),
    ),
    ("029", include_str!("../sql/029_bid_auction_scope.sql")),
    ("030", include_str!("../sql/030_bid_commitment_auction.sql")),
    ("031", include_str!("../sql/031_rescan_reveal_pairing.sql")),
    (
        "032",
        include_str!("../sql/032_clear_seeded_mainnet_explorer.sql"),
    ),
    ("033", include_str!("../sql/033_shakedex.sql")),
    ("034", include_str!("../sql/034_shakedex_listings.sql")),
    (
        "035",
        include_str!("../sql/035_shakedex_listing_finalize.sql"),
    ),
    ("036", include_str!("../sql/036_shakedex_cancel.sql")),
    ("037", include_str!("../sql/037_shakedex_market.sql")),
    ("038", include_str!("../sql/038_shakedex_market_step.sql")),
    ("039", include_str!("../sql/039_shakedex_lock_search.sql")),
    (
        "040",
        include_str!("../sql/040_shakedex_managed_elsewhere.sql"),
    ),
    (
        "041",
        include_str!("../sql/041_shakedex_signed_lock_txids.sql"),
    ),
    (
        "042",
        include_str!("../sql/042_bid_index_live_auctions.sql"),
    ),
    ("043", include_str!("../sql/043_shakedex_market_expiry.sql")),
    ("044", include_str!("../sql/044_exchange.sql")),
    (
        "045",
        include_str!("../sql/045_exchange_forget_secrets.sql"),
    ),
    ("046", include_str!("../sql/046_exchange_offer_total.sql")),
    ("047", include_str!("../sql/047_rosen_bridges.sql")),
    ("048", include_str!("../sql/048_hnsfans_api_host.sql")),
    ("049", include_str!("../sql/049_exchange_light_trades.sql")),
    ("050", include_str!("../sql/050_exchange_light_alarm.sql")),
    ("051", include_str!("../sql/051_explorer_per_network.sql")),
];

pub fn run(conn: &Connection) -> Result<(), rusqlite::Error> {
    run_with_progress(conn, |_, _, _| {})
}

fn ensure_version_table(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS schema_version (
            version TEXT PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        ",
    )
}

/// The versions this build knows that the database has not applied yet, in
/// the order they run. Empty for a database that is up to date.
pub fn pending(conn: &Connection) -> Result<Vec<&'static str>, rusqlite::Error> {
    ensure_version_table(conn)?;
    let mut pending = Vec::new();
    for (version, _) in MIGRATIONS {
        let exists: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM schema_version WHERE version = ?1",
            [version],
            |row| row.get(0),
        )?;
        if !exists {
            pending.push(*version);
        }
    }
    Ok(pending)
}

/// [`run`], calling `on_step(step, total, version)` before each pending
/// migration (`step` counts from 1), so a caller can show progress.
pub fn run_with_progress(
    conn: &Connection,
    mut on_step: impl FnMut(usize, usize, &str),
) -> Result<(), rusqlite::Error> {
    let pending = pending(conn)?;
    let total = pending.len();
    for (i, version) in pending.into_iter().enumerate() {
        let Some((_, sql)) = MIGRATIONS.iter().find(|(v, _)| *v == version) else {
            continue;
        };
        on_step(i + 1, total, version);
        apply(conn, version, sql)?;
    }
    Ok(())
}

/// Run one migration so that its changes and its `schema_version` row commit
/// together. Committed apart, a process killed between the two left a
/// migration applied but unrecorded; the next start ran it again, and a step
/// that is not idempotent (042's `CREATE TABLE`, `ADD COLUMN`) then failed on
/// every start.
fn apply(conn: &Connection, version: &str, sql: &str) -> Result<(), rusqlite::Error> {
    let result = conn.execute_batch(&with_version_row(version, sql));
    if result.is_err() && !conn.is_autocommit() {
        // A statement failed inside the migration's transaction: undo it, so
        // the connection is usable and the step can run again from scratch.
        let _ = conn.execute_batch("ROLLBACK");
    }
    result
}

/// `sql` with the row recording `version` inside its transaction. A migration
/// that opens its own transaction (026 and 042 keep pragmas outside it) gets
/// the row before its last `COMMIT`; any other is wrapped in one.
fn with_version_row(version: &str, sql: &str) -> String {
    debug_assert!(version.chars().all(|c| c.is_ascii_digit()));
    let record = format!("INSERT INTO schema_version (version) VALUES ('{version}');\n");
    let last_commit = sql
        .match_indices('\n')
        .map(|(i, _)| i + 1)
        .chain(std::iter::once(0))
        .filter(|&start| {
            sql[start..]
                .trim_start_matches([' ', '\t'])
                .get(..7)
                .is_some_and(|w| w.eq_ignore_ascii_case("COMMIT;"))
        })
        .max();
    match last_commit {
        Some(at) => format!("{}{record}{}", &sql[..at], &sql[at..]),
        None => format!("BEGIN IMMEDIATE;\n{sql}\n{record}COMMIT;\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_migration_records_its_version_inside_its_own_transaction() {
        for (version, sql) in MIGRATIONS {
            let wrapped = with_version_row(version, sql);
            let record = wrapped
                .find(&format!("VALUES ('{version}')"))
                .expect("the version row is in the batch");
            let begin = wrapped
                .to_ascii_uppercase()
                .find("BEGIN")
                .expect("a transaction");
            let commit = wrapped.to_ascii_uppercase().rfind("COMMIT;").unwrap();
            assert!(
                begin < record && record < commit,
                "{version}: the row sits inside BEGIN…COMMIT"
            );
        }
        // A migration with pragmas outside its own transaction keeps them there.
        let own = "PRAGMA foreign_keys = OFF;\nBEGIN;\nCREATE TABLE a (x);\nCOMMIT;\nPRAGMA foreign_keys = ON;\n";
        assert_eq!(
            with_version_row("099", own),
            "PRAGMA foreign_keys = OFF;\nBEGIN;\nCREATE TABLE a (x);\nINSERT INTO schema_version (version) VALUES ('099');\nCOMMIT;\nPRAGMA foreign_keys = ON;\n"
        );
    }

    #[test]
    fn a_failing_migration_leaves_neither_its_changes_nor_its_row() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_version_table(&conn).unwrap();
        for sql in [
            "CREATE TABLE half (x);\nINSERT INTO missing VALUES (1);\n",
            "BEGIN;\nCREATE TABLE half (x);\nINSERT INTO missing VALUES (1);\nCOMMIT;\n",
        ] {
            assert!(apply(&conn, "099", sql).is_err());
            assert!(conn.is_autocommit(), "the failed step was rolled back");
            let tables: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'half'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let rows: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM schema_version WHERE version = '099'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!((tables, rows), (0, 0), "{sql}");
        }
        // And a step that succeeds commits both.
        apply(&conn, "099", "CREATE TABLE whole (x);\n").unwrap();
        assert!(pending(&conn).unwrap().len() == MIGRATIONS.len());
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_version WHERE version = '099'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn pending_lists_what_is_left_and_progress_reports_each_step() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(pending(&conn).unwrap().len(), MIGRATIONS.len());

        // A database that stopped before the last two migrations.
        let (applied, _) = MIGRATIONS.split_at(MIGRATIONS.len() - 2);
        for (version, sql) in applied {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_version (version) VALUES (?1)",
                [version],
            )
            .unwrap();
        }
        let left = pending(&conn).unwrap();
        assert_eq!(
            left,
            vec![
                MIGRATIONS[MIGRATIONS.len() - 2].0,
                MIGRATIONS[MIGRATIONS.len() - 1].0
            ]
        );

        let mut steps = Vec::new();
        run_with_progress(&conn, |step, total, version| {
            steps.push((step, total, version.to_string()))
        })
        .unwrap();
        assert_eq!(
            steps,
            vec![(1, 2, left[0].to_string()), (2, 2, left[1].to_string())]
        );
        assert!(pending(&conn).unwrap().is_empty());
    }

    #[test]
    fn run_applies_all_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();
        // All migrations should be present
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 51, "expected 51 migrations, got {count}");
    }

    /// An in-memory database with every migration before `version` applied
    /// and recorded, as an older release left it.
    fn db_before(version: &str) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_version (
                version TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )
        .unwrap();
        for (v, sql) in MIGRATIONS.iter().filter(|(v, _)| *v < version) {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [v])
                .unwrap();
        }
        conn
    }

    /// `conn` records the last migration as its version.
    fn assert_at_last_migration(conn: &Connection) {
        let top: String = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(top, MIGRATIONS.last().unwrap().0);
    }

    /// A database already at 033 (a real upgrade) takes 034 on top of its
    /// schema and keeps its rows.
    #[test]
    fn migration_034_applies_on_top_of_033() {
        let conn = db_before("034");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'regtest', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'shakedex_listings'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 1);
        let profiles: i64 = conn
            .query_row("SELECT COUNT(*) FROM wallet_profiles", [], |r| r.get(0))
            .unwrap();
        assert_eq!(profiles, 1);
        assert_at_last_migration(&conn);
    }

    /// A database already at 034 (the T2 schema, with listings) takes 035 on
    /// top: the new column exists and the existing listing keeps its row.
    #[test]
    fn migration_035_applies_on_top_of_034() {
        let conn = db_before("035");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'regtest', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, lock_pubkey_hex)
             VALUES ('l1', 'p', 'dexsale', 'buy_now', '02')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let draft: Option<String> = conn
            .query_row(
                "SELECT lock_finalize_draft_id FROM shakedex_listings WHERE id = 'l1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(draft, None);
        assert_at_last_migration(&conn);
    }

    /// A database already at 035 (the T3 schema) takes 036 on top: the four
    /// cancel columns exist, empty, and the existing listing keeps its row.
    #[test]
    fn migration_036_applies_on_top_of_035() {
        let conn = db_before("036");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'regtest', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, state, lock_pubkey_hex)
             VALUES ('l1', 'p', 'dexsale', 'buy_now', 'listed', '02')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let row: (
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<i64>,
            String,
        ) = conn
            .query_row(
                "SELECT cancel_draft_id, cancel_vout, cancel_finalize_draft_id,
                        cancel_blocks_remaining, state
                 FROM shakedex_listings WHERE id = 'l1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row, (None, None, None, None, "listed".to_string()));
        assert_at_last_migration(&conn);
    }

    /// A database already at 036 (the T5 schema) takes 037 on top: the market
    /// columns exist, zero and empty, and the existing listing keeps its row.
    #[test]
    fn migration_037_applies_on_top_of_036() {
        let conn = db_before("037");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'mainnet', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, state, lock_pubkey_hex, publish, market_status)
             VALUES ('l1', 'p', 'dexsale', 'buy_now', 'listed', '02', 1, 'listed')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let row: (i64, Option<String>, String, i64, i64, i64) = conn
            .query_row(
                "SELECT market_attempts, market_error, market_status, market_accepted, market_changed, market_told FROM shakedex_listings WHERE id = 'l1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .unwrap();
        assert_eq!(row, (0, None, "listed".to_string(), 0, 0, 0));
        assert_at_last_migration(&conn);
    }

    /// A database already at 037 (the T6 schema) takes 038 on top: the
    /// listing keeps its row, with no step recorded as sent.
    #[test]
    fn migration_038_applies_on_top_of_037() {
        let conn = db_before("038");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'mainnet', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, state, lock_pubkey_hex, publish, market_status)
             VALUES ('l1', 'p', 'dexsale', 'buy_now', 'listed', '02', 1, 'listed')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let sent: Option<String> = conn
            .query_row(
                "SELECT market_sent_step FROM shakedex_listings WHERE id = 'l1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sent, None);
        assert_at_last_migration(&conn);
    }

    /// A database already at 038 takes 039 on top: an existing profile keeps
    /// its row and starts with no lock search recorded.
    #[test]
    fn migration_039_applies_on_top_of_038() {
        let conn = db_before("039");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'mainnet', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let done: Option<String> = conn
            .query_row(
                "SELECT shakedex_lock_search_done_at FROM wallet_profiles WHERE id = 'p'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(done, None);
        assert_at_last_migration(&conn);
    }

    /// A database already at 039 takes 040 on top: an existing listing
    /// keeps its row and starts not managed elsewhere (R38).
    #[test]
    fn migration_040_applies_on_top_of_039() {
        let conn = db_before("040");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'mainnet', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, state, lock_pubkey_hex, publish, market_status)
             VALUES ('l1', 'p', 'dexsale', 'buy_now', 'listed', '02', 1, 'listed')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let marked: (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT managed_elsewhere_at, foreign_step_json FROM shakedex_listings WHERE id = 'l1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(marked, (None, None));
        assert_at_last_migration(&conn);
    }

    /// A database already at 040 takes 041 on top: every listing that holds
    /// The old index goes and the scanner starts over; `secure_delete` is back
    /// on afterwards, because wallet deletes rely on it.
    #[test]
    fn migration_042_empties_the_bid_index_and_restores_secure_delete() {
        let conn = db_before("042");
        conn.execute_batch("PRAGMA secure_delete = ON;").unwrap();
        conn.execute(
            "INSERT INTO name_bid_outpoints
                 (network, bid_txid, bid_vout, name_hash_hex, name_start_height,
                  lockup_value_doos, height)
             VALUES ('main', 'aa', 0, 'bb', 100, 1, 101)",
            [],
        )
        .unwrap();
        conn.execute("UPDATE chain_scan_cursor SET last_height = 354460", [])
            .unwrap();
        run(&conn).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM name_bid_outpoints", [], |r| r.get(0))
            .unwrap();
        let (last, first): (i64, i64) = conn
            .query_row(
                "SELECT last_height, first_height FROM chain_scan_cursor WHERE network = 'main'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let secure: i64 = conn
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
            .unwrap();
        assert_eq!((rows, last, first, secure), (0, 0, 0, 1));
    }

    /// a lock outpoint has its txid recorded as signed over, lowercased, and
    /// one without an outpoint has none.
    #[test]
    fn migration_041_records_the_lock_txid_of_every_listing_that_has_one() {
        let conn = db_before("041");
        conn.execute(
            "INSERT INTO wallet_profiles (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES ('p', 'P', 'mnemonic_hot', 'mainnet', 'xpub', 0, 0)",
            [],
        )
        .unwrap();
        let upper = "AB".repeat(32);
        conn.execute(
            "INSERT INTO shakedex_listings
                 (id, wallet_profile_id, name, mode, state, lock_pubkey_hex, lock_txid, lock_vout)
             VALUES ('fin', 'p', 'dexsale', 'buy_now', 'finalizing', '02', ?1, 0)",
            [&upper],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shakedex_listings (id, wallet_profile_id, name, mode, state, lock_pubkey_hex)
             VALUES ('ready', 'p', 'other', 'buy_now', 'ready_to_finalize', '02')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT lock_txid, listing_id FROM shakedex_signed_lock_txids")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, [("ab".repeat(32), "fin".to_string())]);
        assert_at_last_migration(&conn);
    }

    /// Every row a release before 012 could hold (008's CHECK: five
    /// statuses) comes through the migrations readable as the same
    /// `DraftStatus`, and the table the migrations leave refuses any other
    /// spelling. No database can hold a status outside the enum: the table
    /// has had a CHECK on `status` since it was created (008).
    #[test]
    fn drafts_from_before_012_read_as_draft_statuses() {
        use crate::db::queries::{get_tx_draft, DraftStatus};
        let conn = db_before("012");
        seed_profile(&conn, "p1");
        let old = [
            "draft",
            "signed",
            "broadcast_pending",
            "broadcasted",
            "failed",
        ];
        for status in old {
            seed_draft(&conn, status, "p1", "send_hns", status, "n", "t");
        }
        let bad = "INSERT INTO wallet_tx_drafts
                (id, wallet_profile_id, action, unsigned_tx_hex, signing_inputs_json,
                 summary_json, status)
             VALUES ('x', 'p1', 'send_hns', '00', '[]', '{}', 'confirmed')";
        assert!(conn.execute(bad, []).is_err(), "008 knows no 'confirmed'");
        run(&conn).unwrap();
        for status in old {
            let row = get_tx_draft(&conn, status).unwrap().unwrap();
            assert_eq!(row.status, status.parse::<DraftStatus>().unwrap());
        }
        conn.execute(bad, []).unwrap();
        let unknown = bad
            .replace("'x'", "'y'")
            .replace("'confirmed'", "'broadcast'");
        assert!(conn.execute(&unknown, []).is_err());
        assert_at_last_migration(&conn);
    }

    #[test]
    fn run_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();
        run(&conn).unwrap(); // second run should not error
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 51);
    }

    #[test]
    fn run_creates_tables() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();
        // Spot-check that key tables exist
        for table in &[
            "assets",
            "batches",
            "settings",
            "wallet_profiles",
            "wallet_tx_drafts",
        ] {
            let exists: bool = conn
                .query_row(
                    "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(exists, "table '{table}' should exist");
        }
    }

    // -- 017 backfill ---------------------------------------------------

    fn seed_profile(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO wallet_profiles
                (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES (?1, ?2, 'watch_only_xpub', 'regtest', 'xpub-fake', 0, 1)",
            rusqlite::params![id, format!("profile {id}")],
        )
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn seed_commitment(
        conn: &Connection,
        profile_id: &str,
        name: &str,
        blind_hex: &str,
        bid_txid: Option<&str>,
        reveal_txid: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO bid_commitments
                (wallet_profile_id, name, name_hash_hex, address, branch, child_index,
                 bid_value_doos, lockup_value_doos, nonce_hex, blind_hex, bid_txid, reveal_txid)
             VALUES (?1, ?2, 'deadbeef', 'hs1qfake', 0, 0, 100000000, 200000000, 'nonce', ?3, ?4, ?5)",
            rusqlite::params![profile_id, name, blind_hex, bid_txid, reveal_txid],
        )
        .unwrap();
    }

    fn seed_draft(
        conn: &Connection,
        id: &str,
        profile_id: &str,
        action: &str,
        status: &str,
        name: &str,
        txid: &str,
    ) {
        let summary_json = format!(r#"{{"name":"{name}","txid":"{txid}"}}"#);
        conn.execute(
            "INSERT INTO wallet_tx_drafts
                (id, wallet_profile_id, action, unsigned_tx_hex, signing_inputs_json,
                 summary_json, status)
             VALUES (?1, ?2, ?3, 'deadbeef', '[]', ?4, ?5)",
            rusqlite::params![id, profile_id, action, summary_json, status],
        )
        .unwrap();
    }

    fn run_backfill(conn: &Connection) {
        conn.execute_batch(include_str!("../sql/017_backfill_bid_txids.sql"))
            .unwrap();
    }

    fn get_bid_txid(conn: &Connection, profile_id: &str, name: &str) -> Option<String> {
        conn.query_row(
            "SELECT bid_txid FROM bid_commitments WHERE wallet_profile_id = ?1 AND name = ?2",
            rusqlite::params![profile_id, name],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn get_reveal_txid(conn: &Connection, profile_id: &str, name: &str) -> Option<String> {
        conn.query_row(
            "SELECT reveal_txid FROM bid_commitments WHERE wallet_profile_id = ?1 AND name = ?2",
            rusqlite::params![profile_id, name],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn backfill_fills_bid_txid_from_confirmed_bid_draft() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        seed_profile(&conn, "profile-a");
        seed_commitment(&conn, "profile-a", "namehold", "blind-1", None, None);
        seed_draft(
            &conn,
            "draft-1",
            "profile-a",
            "bid",
            "confirmed",
            "namehold",
            "d0788cec550272e5631c",
        );

        run_backfill(&conn);

        assert_eq!(
            get_bid_txid(&conn, "profile-a", "namehold"),
            Some("d0788cec550272e5631c".to_string())
        );
    }

    #[test]
    fn backfill_fills_reveal_txid_from_confirmed_reveal_draft() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        seed_profile(&conn, "profile-a");
        seed_commitment(
            &conn,
            "profile-a",
            "namehold",
            "blind-1",
            Some("bid-txid-already-set"),
            None,
        );
        seed_draft(
            &conn,
            "draft-reveal-1",
            "profile-a",
            "reveal",
            "confirmed",
            "namehold",
            "reveal-txid-abc",
        );

        run_backfill(&conn);

        assert_eq!(
            get_reveal_txid(&conn, "profile-a", "namehold"),
            Some("reveal-txid-abc".to_string())
        );
        // bid_txid untouched by the reveal backfill.
        assert_eq!(
            get_bid_txid(&conn, "profile-a", "namehold"),
            Some("bid-txid-already-set".to_string())
        );
    }

    #[test]
    fn backfill_is_idempotent_and_never_overwrites_an_existing_txid() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        seed_profile(&conn, "profile-a");
        // Already backfilled/forward-written row: must not be touched even
        // though a *different* txid is sitting in a matching draft.
        seed_commitment(
            &conn,
            "profile-a",
            "already-set",
            "blind-1",
            Some("original-txid"),
            None,
        );
        seed_draft(
            &conn,
            "draft-1",
            "profile-a",
            "bid",
            "confirmed",
            "already-set",
            "different-txid-should-not-apply",
        );

        // NULL row that should get backfilled.
        seed_commitment(&conn, "profile-a", "null-name", "blind-2", None, None);
        seed_draft(
            &conn,
            "draft-2",
            "profile-a",
            "bid",
            "confirmed",
            "null-name",
            "fresh-txid",
        );

        run_backfill(&conn);
        run_backfill(&conn); // second run must be a no-op

        assert_eq!(
            get_bid_txid(&conn, "profile-a", "already-set"),
            Some("original-txid".to_string()),
            "pre-existing txid must never be overwritten"
        );
        assert_eq!(
            get_bid_txid(&conn, "profile-a", "null-name"),
            Some("fresh-txid".to_string())
        );

        // Run once more for good measure — values must be stable.
        run_backfill(&conn);
        assert_eq!(
            get_bid_txid(&conn, "profile-a", "already-set"),
            Some("original-txid".to_string())
        );
        assert_eq!(
            get_bid_txid(&conn, "profile-a", "null-name"),
            Some("fresh-txid".to_string())
        );
    }

    #[test]
    fn backfill_respects_per_wallet_isolation() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        seed_profile(&conn, "profile-a");
        seed_profile(&conn, "profile-b");

        // profile-a has a bare commitment with no matching draft of its own.
        seed_commitment(&conn, "profile-a", "shared-name", "blind-a", None, None);
        // profile-b has a confirmed draft for the SAME name.
        seed_draft(
            &conn,
            "draft-b",
            "profile-b",
            "bid",
            "confirmed",
            "shared-name",
            "profile-b-txid",
        );

        run_backfill(&conn);

        assert_eq!(
            get_bid_txid(&conn, "profile-a", "shared-name"),
            None,
            "a draft from profile B must never backfill profile A's commitment"
        );
    }

    #[test]
    fn backfill_skips_dropped_and_failed_drafts() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        seed_profile(&conn, "profile-a");
        seed_commitment(&conn, "profile-a", "namehold", "blind-1", None, None);
        seed_draft(
            &conn,
            "draft-dropped",
            "profile-a",
            "bid",
            "dropped",
            "namehold",
            "dropped-txid",
        );
        seed_draft(
            &conn,
            "draft-failed",
            "profile-a",
            "bid",
            "failed",
            "namehold",
            "failed-txid",
        );

        run_backfill(&conn);

        assert_eq!(
            get_bid_txid(&conn, "profile-a", "namehold"),
            None,
            "dropped/failed drafts must not be used as a backfill source"
        );
    }

    // -- 026 FK safety (ledger hardware profiles) ---------------------------

    #[test]
    fn migration_026_preserves_child_rows_during_wallet_profiles_rebuild() {
        let conn = Connection::open_in_memory().unwrap();
        // Run migrations 001-025 (stop before 026).
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_version (
                version TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            ",
        )
        .unwrap();
        for (version, sql) in MIGRATIONS.iter().take(25) {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_version (version) VALUES (?1)",
                [*version],
            )
            .unwrap();
        }

        // Seed a profile with child rows (addresses, UTXOs, secrets, name states).
        conn.execute(
            "INSERT INTO wallet_profiles
                (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES (?, ?, 'watch_only_xpub', 'mainnet', 'xpub-fake', 0, 1)",
            rusqlite::params!["profile-1", "Test Profile"],
        )
        .unwrap();

        // Seed derived addresses.
        conn.execute(
            "INSERT INTO derived_addresses
                (wallet_profile_id, account_index, branch, child_index, address,
                 script_pubkey_hex, public_key_hex)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params!["profile-1", 0, 0, 0, "hs1q1234", "0014aa", "02aa"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO derived_addresses
                (wallet_profile_id, account_index, branch, child_index, address,
                 script_pubkey_hex, public_key_hex)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params!["profile-1", 0, 0, 1, "hs1q5678", "0014bb", "02bb"],
        )
        .unwrap();

        // Seed tracked UTXOs.
        conn.execute(
            "INSERT INTO tracked_utxos
                (wallet_profile_id, txid, vout, address, script_pubkey_hex, value_doos)
             VALUES (?, ?, ?, ?, ?, ?)",
            rusqlite::params!["profile-1", "aabbcc", 0, "hs1q1234", "0014aa", 100000],
        )
        .unwrap();

        // Seed tracked name states.
        conn.execute(
            "INSERT INTO tracked_name_states
                (wallet_profile_id, name, name_hash_hex, state, height)
             VALUES (?, ?, ?, ?, ?)",
            rusqlite::params!["profile-1", "myname", "deadbeef", "CLOSED", 100],
        )
        .unwrap();

        // Seed wallet_secrets (encrypted vault).
        conn.execute(
            "INSERT INTO wallet_secrets
                (wallet_profile_id, kdf_salt_hex, nonce_hex, ciphertext_hex, public_fingerprint)
             VALUES (?, ?, ?, ?, ?)",
            rusqlite::params!["profile-1", "salt00", "nonce00", "encrypted_blob", "fp00"],
        )
        .unwrap();

        // Verify child rows exist before migration 026.
        let addr_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_addresses WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            addr_count, 2,
            "should have 2 addresses before migration 026"
        );

        let utxo_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracked_utxos WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(utxo_count, 1, "should have 1 UTXO before migration 026");

        let name_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracked_name_states WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            name_count, 1,
            "should have 1 name state before migration 026"
        );

        let secret_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallet_secrets WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(secret_count, 1, "should have 1 secret before migration 026");

        // Run migration 026 (the one being tested).
        conn.execute_batch(MIGRATIONS[25].1).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (?1)", ["026"])
            .unwrap();

        // Verify child rows SURVIVED the table rebuild.
        let addr_count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_addresses WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            addr_count_after, 2,
            "migration 026 must NOT cascade-delete derived_addresses"
        );

        let utxo_count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracked_utxos WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            utxo_count_after, 1,
            "migration 026 must NOT cascade-delete tracked_utxos"
        );

        let name_count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tracked_name_states WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            name_count_after, 1,
            "migration 026 must NOT cascade-delete tracked_name_states"
        );

        let secret_count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallet_secrets WHERE wallet_profile_id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            secret_count_after, 1,
            "migration 026 must NOT cascade-delete wallet_secrets"
        );

        // Verify FK constraints are still enforced after the migration.
        let fk_enabled: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(
            fk_enabled, 1,
            "foreign_keys pragma must be ON after migration"
        );

        // Verify no FK violations exist.
        let violations: Vec<String> = conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |_row| Ok(String::new()))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            violations.is_empty(),
            "migration 026 must not introduce FK violations"
        );
    }

    fn apply_migrations_through_025(conn: &Connection) {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_version (
                version TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            ",
        )
        .unwrap();
        for (version, sql) in MIGRATIONS.iter().take(25) {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_version (version) VALUES (?1)",
                [*version],
            )
            .unwrap();
        }
    }

    /// A retry after a crash mid-migration re-runs the same SQL from scratch
    /// (schema_version's "026" row is only inserted once execute_batch
    /// returns). The rename dance must tolerate being applied to a
    /// wallet_profiles it already produced, without losing existing rows.
    #[test]
    fn migration_026_can_be_reapplied_directly_without_losing_data() {
        let conn = Connection::open_in_memory().unwrap();
        apply_migrations_through_025(&conn);

        conn.execute_batch(MIGRATIONS[25].1).unwrap();

        conn.execute(
            "INSERT INTO wallet_profiles
                (id, label, kind, network, account_xpub, account_index, watch_only)
             VALUES (?, ?, 'ledger_hardware', 'mainnet', 'xpub-fake', 0, 1)",
            rusqlite::params!["profile-1", "Ledger Profile"],
        )
        .unwrap();

        // Re-run the exact same migration SQL a second time, as a retry
        // would after a crash left schema_version without a "026" row.
        conn.execute_batch(MIGRATIONS[25].1)
            .expect("migration 026 must be safe to re-run directly");

        let label: String = conn
            .query_row(
                "SELECT label FROM wallet_profiles WHERE id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            label, "Ledger Profile",
            "re-running migration 026 must not lose existing wallet_profiles rows"
        );

        let kind_allows_ledger: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallet_profiles WHERE kind = 'ledger_hardware'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind_allows_ledger, 1);
    }

    /// If the process is killed partway through migration 026 — after the
    /// scratch table's `DROP TABLE wallet_profiles` but before `COMMIT` —
    /// the wrapping transaction must roll the whole batch back, not leave
    /// the database without a `wallet_profiles` table.
    #[test]
    fn migration_026_aborted_transaction_leaves_wallet_profiles_intact() {
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!(
            "namehold_migration_026_abort_test_{pid}_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&path);

        {
            let conn = crate::db::connection::open(&path).unwrap();
            apply_migrations_through_025(&conn);
            conn.execute(
                "INSERT INTO wallet_profiles
                    (id, label, kind, network, account_xpub, account_index, watch_only)
                 VALUES (?, ?, 'watch_only_xpub', 'mainnet', 'xpub-fake', 0, 1)",
                rusqlite::params!["profile-1", "Pre-existing Profile"],
            )
            .unwrap();

            // Replay migration 026's statements up to (but not including)
            // COMMIT, simulating a crash right after the DROP — the moment
            // the old, non-transactional SQL would have left no
            // wallet_profiles table at all.
            conn.execute_batch(
                "
                PRAGMA foreign_keys = OFF;
                BEGIN;
                DROP TABLE IF EXISTS wallet_profiles_new;
                CREATE TABLE wallet_profiles_new (
                    id TEXT PRIMARY KEY, label TEXT NOT NULL, kind TEXT NOT NULL,
                    network TEXT NOT NULL, account_xpub TEXT NOT NULL,
                    account_index INTEGER NOT NULL DEFAULT 0,
                    receive_depth INTEGER NOT NULL DEFAULT 0,
                    change_depth INTEGER NOT NULL DEFAULT 0,
                    receive_address TEXT, last_synced_height INTEGER,
                    last_synced_at TEXT, watch_only INTEGER NOT NULL DEFAULT 0,
                    last_explorer_sync_at TEXT,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
                );
                INSERT INTO wallet_profiles_new
                    (id, label, kind, network, account_xpub, account_index, receive_depth,
                     change_depth, receive_address, last_synced_height, last_synced_at,
                     watch_only, last_explorer_sync_at, created_at, updated_at)
                SELECT
                    id, label, kind, network, account_xpub, account_index, receive_depth,
                    change_depth, receive_address, last_synced_height, last_synced_at,
                    watch_only, last_explorer_sync_at, created_at, updated_at
                FROM wallet_profiles;
                DROP TABLE wallet_profiles;
                ",
            )
            .unwrap();
            // Connection dropped here without COMMIT — the uncommitted
            // transaction (including the DROP) must be discarded, not
            // persisted, when the connection closes.
        }

        let conn = crate::db::connection::open(&path).unwrap();
        let label: String = conn
            .query_row(
                "SELECT label FROM wallet_profiles WHERE id = ?",
                ["profile-1"],
                |row| row.get(0),
            )
            .expect(
                "wallet_profiles must survive an aborted mid-migration transaction \
                 (an uncommitted DROP TABLE must roll back, not persist)",
            );
        assert_eq!(label, "Pre-existing Profile");

        let _ = std::fs::remove_file(&path);
    }
}
