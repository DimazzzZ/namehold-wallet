# Sell HNS on another chain

HNS also trades on decentralized exchanges on other chains. The [Rosen](https://app.rosen.tech) bridge moves your HNS there as wrapped HNS, which you can then swap or hold.

## Before you start

- **A wallet on that chain.** For BNB Chain or Ethereum, [MetaMask](https://metamask.io) works: install it and add BNB Chain from its network list. Copy your address there (it starts with `0x`).
- **That chain's coin for its fees.** Swapping on BNB Chain costs a little BNB. Buy some on an exchange and withdraw it to your address on BNB Chain.
- **Enough HNS.** Rosen takes a bridge fee of several thousand HNS. The bridge card on [Exchange](/exchange) shows each chain's minimum. Below it the bridge is refused.
- **A wallet in Namehold with its recovery phrase on this computer**, on mainnet, synced and unlocked. Ledger and watch-only wallets cannot bridge.

## Bridge the HNS

1. Open [Exchange](/exchange). In the **Bridge HNS to other chains** card, check where wrapped HNS trades. Today the only pool is PancakeSwap on BNB Chain.
2. Press **Bridge…**.
3. Pick **To chain**, paste your **Address on that chain** and type the **Amount (HNS)**. The dialog shows the fees, what you receive and about what it is worth in dollars.
4. Press **Review**, check the rows in the secure window, then **Sign & Broadcast**.
5. Follow it in [Activity](/activity). Rosen takes about an hour. The status comes from Rosen.

## Sell it on BNB Chain

1. In MetaMask, on BNB Chain, import the token by Rosen's address: `0x034ab5561e64194b583aa2d3b0a0382c7d3ebf8a`. Your wrapped HNS shows up. Never add an "HNS" token found by name: anyone can make one.
2. Open [PancakeSwap](https://pancakeswap.finance/swap?chain=bsc&inputCurrency=0x034ab5561e64194b583aa2d3b0a0382c7d3ebf8a) (or the pool link on the bridge card), connect MetaMask and swap HNS for BNB or another coin.
3. The pool is small, about a thousand dollars. A large sale moves the price against you: check the price PancakeSwap quotes before you confirm, and sell in parts if it drops too far.

## Other chains

- **Ethereum:** Rosen's token is `0x7db56cac06c840835d488c6f41300fb9115da804`. No DEX pool for it was found; the bridge card shows one if it appears.
- **Ergo and Cardano:** you need that chain's own wallet. Namehold does not track a price there.

## Bring it back

Bridge the wrapped HNS back from that chain on [Rosen](https://app.rosen.tech), with that chain's wallet. Use a receive address from the Receive card on the [Wallet](/) page as the destination.

## What can go wrong

- **There is no refund.** HNS locked below Rosen's fee stays locked. Rosen can also raise its fee before it processes your transfer.
- **A wrong address loses the coins.** Namehold checks that the address belongs to the chain you picked, but not that it is yours. Copy it from your wallet, do not type it.
- Rosen is a third party: its guards hold the HNS you lock.
