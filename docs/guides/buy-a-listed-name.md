# Buy a listed name

Names their owners sell through Shakedex are listed on the [Market](/market). You buy one in a single transaction and finalize it about two days later to make it yours.

## Before you start

- A wallet with its recovery phrase on this computer. Ledger and watch-only wallets cannot buy.
- A local node, or a remote node with sending allowed. Your node checks every listing before you can buy it.
- On mainnet, turn on buying: the Market's banner has a **Turn on buying** button.
- HNS for the price, the market fee and the network fee.

## Steps

1. Open [Market](/market). Find the name with **Find a name**, or sort by the lowest price.
2. Click the listing. The panel shows the price now, for a falling-price auction when it drops next, and what your node checked.
3. Check the total: the price, the LearnHNS fee and the network fee.

   ![A listing's panel: the price now, what your node checked, the total with the LearnHNS fee, and the steps to finalize](../assets/guides/buy.png)

4. Press **Buy**, unlock in the secure window and confirm. The purchase appears under **Your purchases**.
5. Wait for the transfer lockup: about two days. A notification tells you when it is over.
6. Press **Finalize** in **Your purchases** or on the [Names](/names) page. The name is yours only after this.
7. Update its DNS records: the name keeps the seller's until you do.

A listing outside the Market (a file or a market.learnhns.com link) can be bought with **Import listing…** at the top right.

## What can go wrong

- **Not finalizing in time.** A purchase whose name expires before you finalize is lost: you paid, and the name is not yours. The panel warns when a name expires soon.
- **The price changed.** In a falling-price auction a cheaper step may start before you send. Namehold then sends nothing and shows the new price.
- **A fee you did not expect.** A market fee other than LearnHNS's own, or one above 5%, is not ticked for you.
