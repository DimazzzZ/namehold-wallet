# Get a name at auction

A name nobody owns is sold in a sealed-bid auction that takes about two weeks. The winner pays the second-highest bid.

## Before you start

- A wallet with HNS for your bid, plus a little for fees, and sending turned on. A watch-only wallet cannot bid; with a Ledger you confirm each step on the device.
- Time: you must come back about five days after you bid, to reveal it. A bid not revealed in time loses its whole lockup.

## Steps

1. Open [Names](/names), type the name in **Find a name to open, bid on or watch** and press **Look up**.
2. If nobody has opened it, press **Open auction…** on the card, then **Open** on the name's page, and confirm. Opening takes about 6 hours; the page counts down.
3. When the name is in Bidding (about 5 days), enter both amounts, then press **Bid**:
   - **Bid (HNS)**: what you are willing to pay.
   - **Lockup (HNS)**: what gets locked, at least the bid. Anything above the bid hides your real bid and comes back after the reveal.

   ![The bid form: Bid and Lockup, the warning that an unrevealed lockup is lost, and the Bid button](../assets/guides/bid.png)

4. When Bidding ends, the name moves to Reveal (about 10 days). Press **Reveal** on the name's page. The **Needs you** card on the [Wallet](/) page lists every bid waiting for a reveal, with a countdown.
5. When the auction closes:
   - **You won:** press **Register**. You pay the second-highest bid; the rest of your lockup comes back. Then set its DNS records.
   - **You lost:** press **Redeem** to get your lockup back.

## What can go wrong

- **No reveal, no money.** A bid you do not reveal before Reveal ends loses its lockup for good.
- **Lost bid data.** After a reinstall without a backup, the name's page offers **Recover bid** during Reveal; type your bid amount or let it search.
- **Someone bids higher.** You see other bids only after the reveal. You can place more bids on the same name while it is in Bidding.
