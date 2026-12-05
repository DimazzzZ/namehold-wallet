import { useState } from "react";
import { ArrowLeftRight, ExternalLink } from "lucide-react";
import { Card } from "../ui/Card";
import { Icon } from "../ui/Icon";
import { Spinner } from "../ui/Spinner";
import { GatedButton } from "./GatedButton";
import { BridgeDialog } from "../BridgeDialog";
import { isSignerUnlockedFor } from "../../lib/signer";
import { mapError } from "../../lib/errors";
import { GITHUB_REPO_URL, openExternal } from "../../lib/openExternal";
import { formatHnsShort } from "../../lib/utils";
import {
  useActiveProfile,
  useSignerSession,
  useWalletBalances,
  useWriteCapability,
} from "../../queries/wallet";
import {
  bridgeChainLabel,
  dexLabel,
  premiumText,
  usdPrice,
  usdShort,
  useRosenMarkets,
  type BridgeChainMarket,
} from "../../queries/rosen";

export const BRIDGE_WALLET_ONLY =
  "Bridging works only from a mainnet wallet whose recovery phrase is on this computer.";
export const BRIDGE_NO_COINS =
  "This wallet has no spendable HNS. Sync your coins on the wallet page first.";
export const BRIDGE_GUIDE_URL = `${GITHUB_REPO_URL}/blob/main/docs/USER_MANUAL.md#10d-bridge-hns`;

const STEPS = [
  "Here: send HNS to the bridge with your address on that chain.",
  "Rosen: about an hour later, wrapped HNS arrives at that address.",
  "There: swap or hold it with that chain's wallet. You need that chain's coin for its fees (BNB on BNB Chain).",
];

const hnsWhole = (doos: number): string =>
  Math.ceil(doos / 1_000_000).toLocaleString("en-US") + " HNS";

function MarketCell({ chain, hnsUsd }: { chain: BridgeChainMarket; hnsUsd: number | null }) {
  const m = chain.market;
  if (chain.marketError) return <span className="text-gray-500">Price not read</span>;
  if (!chain.tracked) return <span className="text-gray-500">Price not tracked</span>;
  if (!m) return <span className="text-gray-500">No DEX price found</span>;
  // The backend builds this link; anything else is not opened.
  const linkable = m.pairUrl.startsWith("https://dexscreener.com/");
  return (
    <>
      <button
        disabled={!linkable}
        type="button"
        className="inline-flex items-center gap-1 text-blue-700 hover:underline"
        onClick={() => linkable && void openExternal(m.pairUrl)}
        data-testid={`bridge-market-${chain.target}`}
      >
        {dexLabel(m.dex)} {usdPrice(m.priceUsd)}
        <Icon icon={ExternalLink} size={12} />
      </button>
      <div className="text-xs text-gray-500">
        {hnsUsd != null && `${premiumText(m.priceUsd, hnsUsd)} vs HNS · `}pool{" "}
        {usdShort(m.liquidityUsd)}
      </div>
    </>
  );
}

/** Bridge HNS out through Rosen: why, how, and each chain's fees and market. */
export function BridgeCard() {
  const { data: profile } = useActiveProfile();
  const { data: signer } = useSignerSession();
  const { data: writeCap } = useWriteCapability();
  const { data: balances } = useWalletBalances();
  const markets = useRosenMarkets(profile?.id);
  const [open, setOpen] = useState(false);

  const spendable = balances?.liquidDoos ?? 0;
  // Rosen bridges mainnet HNS, and only from a recovery-phrase wallet (the
  // backend refuses the rest). The exchange's own gate does not apply.
  const refusal = !(profile?.kind === "mnemonic_hot" && profile.network === "mainnet")
    ? BRIDGE_WALLET_ONLY
    : !writeCap?.canWrite
      ? (writeCap?.reason ?? "Connect a node, Sync to read your coins, then unlock to send.")
      : spendable === 0
        ? BRIDGE_NO_COINS
        : null;

  const m = markets.data;
  const flat = m?.chains.find((c) => c.bridgeFee != null);
  // One line when every chain has the same bridge fee, else one entry per chain.
  const sameFee = m?.chains.every(
    (c) => c.bridgeFee === flat?.bridgeFee && c.ratioBp === flat?.ratioBp,
  );

  return (
    <Card
      title="Bridge HNS to other chains"
      actions={
        <GatedButton
          size="sm"
          variant="secondary"
          data-testid="exchange-bridge"
          refusal={refusal}
          onClick={() => setOpen(true)}
          className="inline-flex items-center gap-1.5"
        >
          <Icon icon={ArrowLeftRight} size={14} /> Bridge…
        </GatedButton>
      }
    >
      <div className="space-y-3 text-sm" data-testid="bridge-card">
        <p className="text-gray-700">Sell or use HNS on another chain, where it trades on DEXes.</p>
        <ol className="list-decimal space-y-1 pl-5 text-gray-600">
          {STEPS.map((s) => (
            <li key={s}>{s}</li>
          ))}
        </ol>

        {markets.isPending ? (
          <div className="flex items-center gap-2 text-gray-500">
            <Spinner /> Reading fees and prices…
          </div>
        ) : markets.isError || !m ? (
          <p role="alert" className="text-red-600 wrap-anywhere">
            {mapError(markets.error)}
          </p>
        ) : (
          <>
            <table className="w-full text-left" data-testid="bridge-markets">
              <thead className="text-xs text-gray-500">
                <tr>
                  <th className="py-1 pr-2 font-medium">Chain</th>
                  <th className="py-1 pr-2 font-medium">Where it trades</th>
                  <th className="py-1 pr-2 text-right font-medium">Network fee</th>
                  <th className="py-1 text-right font-medium">Minimum</th>
                </tr>
              </thead>
              <tbody>
                {m.chains.map((c) => (
                  <tr key={c.target} className="border-t border-gray-100 align-top">
                    <td className="py-1.5 pr-2 text-gray-900">{bridgeChainLabel(c.target)}</td>
                    <td className="py-1.5 pr-2">
                      <MarketCell chain={c} hnsUsd={m.hnsUsd} />
                    </td>
                    <td className="py-1.5 pr-2 text-right tabular-nums">
                      {c.networkFee == null ? "Not read" : `${formatHnsShort(c.networkFee)} HNS`}
                    </td>
                    <td className="py-1.5 text-right tabular-nums">
                      {c.minimum == null ? "Not read" : hnsWhole(c.minimum)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {m.feeError && (
              <p className="text-amber-700 wrap-anywhere" data-testid="bridge-fee-error">
                Fees not read: {mapError(m.feeError)}
              </p>
            )}
            {flat?.bridgeFee != null && !sameFee && (
              <p className="text-gray-600">
                Bridge fee:{" "}
                {m.chains
                  .map(
                    (c) =>
                      `${bridgeChainLabel(c.target)} ${c.bridgeFee == null ? "not read" : `${formatHnsShort(c.bridgeFee)} HNS`}`,
                  )
                  .join(", ")}
                .
              </p>
            )}
            {flat?.bridgeFee != null && sameFee && (
              <p className="text-gray-600">
                Bridge fee: {formatHnsShort(flat.bridgeFee)} HNS
                {flat.ratioBp
                  ? ` or ${flat.ratioBp / 100}% of the amount, whichever is larger`
                  : ""}
                .
              </p>
            )}
            <p className="text-xs text-gray-500">
              {m.hnsUsd != null ? `HNS: ${usdPrice(m.hnsUsd)} (CoinGecko).` : "HNS price not read."}{" "}
              Prices from DexScreener, estimates; a small pool moves when you sell into it.
            </p>
          </>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-amber-700">No refund: HNS locked below Rosen's fee stays locked.</p>
          <button
            type="button"
            className="inline-flex items-center gap-1 text-blue-700 hover:underline"
            onClick={() => void openExternal(BRIDGE_GUIDE_URL)}
            data-testid="bridge-guide"
          >
            How it works <Icon icon={ExternalLink} size={12} />
          </button>
        </div>
      </div>
      {open && profile && (
        <BridgeDialog
          onClose={() => setOpen(false)}
          profileId={profile.id}
          unlocked={isSignerUnlockedFor(signer, profile.id)}
          spendable={spendable}
        />
      )}
    </Card>
  );
}
