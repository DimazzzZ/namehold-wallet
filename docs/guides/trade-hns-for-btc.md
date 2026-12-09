# Trade HNS for BTC

The [Exchange](/exchange) is an order book where people trade HNS and BTC directly, as atomic swaps: both sides get paid, or both get their own coins back. Nobody holds your coins in between.

## Before you start

- A wallet with its recovery phrase on this computer and a node on this computer. In light mode, turn on **Exchange in light mode (experimental)** in [Settings › Advanced](/settings?section=advanced) first: the explorer then has to confirm the seller's lock before Namehold reveals your secret, and warns a seller whose node misses the buyer's claim.
- Press **Enable exchange** on the Exchange page. It creates a Bitcoin account from the same recovery phrase.
- Trades are 0.0005 to 0.1 BTC each on mainnet. It is a beta: try a small trade first.

## Steps

1. **Take an offer** in the **Order book** tab, or press **Make an offer…** to publish your own: the HNS per trade and the price in sats for 1 HNS.

   ![The order book: offers to sell HNS and to buy HNS, each with Take](../assets/guides/exchange.png)

2. **The buyer confirms** in the secure window. That signs the buyer's whole side, and the BTC is locked.
3. **The seller confirms** once the BTC lock has its confirmations, before the deadline the trade card shows. The HNS is locked.
4. **The rest happens on its own**: the buyer's Namehold claims the HNS, then the seller's claims the BTC. Follow it under **My trades**.

To buy HNS, first put BTC in the **BTC account** card: it gives a receive address. **Withdraw…** sends BTC out.

## What can go wrong

- **The other side disappears.** Your coins come back by themselves after the refund time on the trade card: about a day for BTC, about 12 hours for HNS.
- **You are the seller and your computer is off.** Keep the background sync on until the trade completes, and set a watchtower in the Exchange settings: it claims your BTC if you cannot.
- **An offer needs you.** Each trade on your offer waits for your confirmation in the app.
