# Sell a name

You sell a name through Shakedex: you lock it, set a price, and anyone can buy it without you being online. It takes two steps, about two days apart.

## Before you start

- A wallet with its recovery phrase on this computer and a node that can send.
- On mainnet, turn on "Allow buying and selling names on mainnet through Shakedex (experimental)" in [Settings](/settings).
- A name that does not expire soon. Renew it first if it does: a name in the lock cannot be renewed.

## Steps

1. Open the name from [Names](/names) and go to its **Transfer & sell** tab. Press **Sell…**.
2. Choose **Buy Now** (one price) or **Reverse auction** (the price falls step by step to a floor). On mainnet, keep **Publish on LearnHNS Market** ticked to list it there.
3. Press **Lock name** and confirm in the secure window. The name goes into a lock.
4. Wait for the transfer lockup: about two days. A notification tells you when it is over.
5. Open [Market](/market) › **My listings** and press **Finalize & sign**. Set the price, or the reverse auction's start, floor and steps, then confirm. The listing reads **Listed for sale** once that is mined.
6. When someone buys it, the row reads **Sold** and the HNS arrives in your wallet.

   ![My listings: two names listed for sale, one still in its transfer lockup](../assets/guides/sell.png)

## Changing your mind

- **Lower price** signs a lower price. A price can only go down, never up.
- **Cancel listing**, then **Finalize home** once the cancel is mined and its lockup is over, brings the name back.

## What can go wrong

- **Old prices stay valid.** Every price you signed can be used by anyone with the listing file until the listing is cancelled and the cancel is mined.
- **DNS is frozen.** While the name is in the lock, its records cannot be changed.
- **Publishing is public.** LearnHNS Market sees the name, its price and your IP address.
