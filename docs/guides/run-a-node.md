# Run a node: Namehold's hsd or your own

To send, Namehold needs a Handshake node: hsd. Namehold can download and run its own, so there is nothing to install, or run one you installed, or connect to one somewhere else. Reading balances and names works without any of them.

## Before you start

- macOS (Apple silicon or Intel), Windows x64 or Linux x64 for Namehold's own hsd. On other systems install hsd yourself.
- A connection to GitHub for the download, about 51 to 62 MB depending on the system.

## Three ways to a node

Wherever sending needs a node and there is none, Namehold offers the same three: on the first screen, in the readiness panel at the top right (**Set up a node**), on the [Wallet](/) when your coins wait for a node, in [Settings](/settings) › Connections, and on the [Exchange](/exchange).

- **Download hsd from Namehold.** Light mode is picked: about 150 MB and an hour or two to sync, then it sends like a full node. Pick **Full node** instead for about 125 GB and a day or more of sync, with nothing learned about your addresses. The button downloads hsd, switches the wallet to that node and starts it.
- **I have my own hsd.** Namehold finds an hsd from Homebrew, npm or nvm by itself. Set the path of any other in [Settings › Node & tray](/settings?section=node).
- **Connect a remote node.** An hsd full node you run elsewhere, by its address and API key, in [Settings › Connections](/settings?section=connections). The Exchange does not offer it: a remote node could show a fake lock.

You can switch between light mode and a full node any time in Settings › Connections › Chain source.

## Steps

1. Pick **Download hsd from Namehold**, or press **Download hsd** in [Settings › Node & tray](/settings?section=node).
2. The secure window shows what will be downloaded: hsd 8.0.0 for this computer, its size, the address on GitHub and its SHA-256. Press **Download hsd** there. **Cancel** downloads nothing.
3. Watch the bar. **Cancel** stops the download and deletes what came so far.
4. Picked from the first screen, the readiness panel, the Wallet or the Exchange, the choice of light mode or full node is then saved: a second secure window asks when that changes a setting. From the readiness panel, the Wallet and the Exchange the node then starts by itself; otherwise press **Start** in Settings › Node & tray.
5. Settings › Node & tray now marks **Namehold's own hsd** as **In use**, and the node panel reads "hsd 8.0.0, downloaded by Namehold".

   ![Settings › Node & tray: Namehold's own hsd in use, beside the path field for your own hsd](../assets/guides/run-a-node.png)

## What Namehold checks

- It downloads only the one file this version of Namehold names, from GitHub only, and stops past its size.
- The file must have the size and SHA-256 this version carries before one byte is unpacked; otherwise it is deleted.
- Every unpacked file is checked against the bundle's list, and checked again before each start.

## Which hsd runs

A path set in Settings › Node & tray first, then Namehold's own hsd, then one found on this computer. To go back to your own hsd, set its path, or press **Remove downloaded hsd**. Remove never touches the synced chain, so either hsd goes on from where the other stopped.

## If something goes wrong

- **"the downloaded file is not the one this version of Namehold expects"**: the download was damaged or replaced on the way. Press **Try again**.
- **"the downloaded hsd has changed on disk"**: a file of it changed since it was checked (an antivirus, a failing disk). Press **Download hsd again** in Settings › Node & tray.
- **"a program still uses the downloaded hsd"**: an hsd started from the download outside Namehold holds it (on Windows). Close it and try again.
- **Remove is refused**: a node Namehold started is running. Stop it in Settings › Node & tray first.
- **No download offered**: Namehold has none for this system. Install hsd yourself and use **I have my own hsd**.
