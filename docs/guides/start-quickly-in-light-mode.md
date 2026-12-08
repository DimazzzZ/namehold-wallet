# Start quickly in light mode

Light mode runs a small SPV node on this computer instead of a full node: about 150 MB and an hour or two to sync, then it sends like a full node. Your keys stay in Namehold, as in every mode.

## Before you start

- hsd installed, as for a local full node. On Windows, a Node RPC API key set in [Settings](/settings) › Connections first.
- About half an hour for the first sync of each wallet, after the node itself has synced.

## Steps

1. Choose light mode. On first launch, pick **Light mode (new, quick start)** under **How do you want to connect?** Later, open [Settings](/settings) › Connections and set **Chain source** to "Light mode — a small SPV node on this device that sends".

   ![The Chain source selector in Settings set to light mode](../assets/guides/light-mode.png)

2. Press **Save settings** and confirm in the secure window. If you switched from another mode, stop and start the node in Settings › Node & tray.
3. Wait for the node to sync. The readiness panel at the top right reads "Light mode: coins from your SPV node, other reads from the explorer".
4. Press **Sync** on the [Wallet](/). The first time takes about half an hour: the node rereads the chain for this wallet, and the progress line says so.
5. When it is done, press **Sync** again. Your balance and history now come from your node.
6. Send HNS, bid, reveal and the other name actions as with a full node.

## What light mode cannot do

- **Shakedex and Speed up.** Selling and buying names on the Market and Speed up need a full node. The HNS⇄BTC exchange works in light mode once you turn on **Exchange in light mode (experimental)** in [Settings › Advanced](/settings?section=advanced); the explorer then stands beside your node.
- **Current name details.** A name's owner and records can trail the chain by a few hours. Auction phases do not lag.
- **Say a send was refused.** A send shows as sent until it is mined.

## Privacy

The node asks its peers for your transactions with a filter, so they can tell which addresses are yours. A full node does not reveal them.
