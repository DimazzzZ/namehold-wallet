import { useState } from "react";
import { GuideLink } from "../help/GuideLink";
import { ArrowLeftRight } from "lucide-react";
import { Card } from "../ui/Card";
import { Icon } from "../ui/Icon";
import { GatedButton } from "./GatedButton";
import { BridgeDialog } from "../BridgeDialog";
import { isSignerUnlockedFor } from "../../lib/signer";
import {
  useActiveProfile,
  useSignerSession,
  useWalletBalances,
  useWriteCapability,
} from "../../queries/wallet";

export const BRIDGE_WALLET_ONLY =
  "Bridging works only from a mainnet wallet whose recovery phrase is on this computer.";
export const BRIDGE_NO_COINS =
  "This wallet has no spendable HNS. Sync your coins on the wallet page first.";

/** Bridge HNS out through Rosen, from the active wallet; independent of the exchange's own gate. */
export function BridgeCard() {
  const { data: profile } = useActiveProfile();
  const { data: signer } = useSignerSession();
  const { data: writeCap } = useWriteCapability();
  const { data: balances } = useWalletBalances();
  const [open, setOpen] = useState(false);

  const spendable = balances?.liquidDoos ?? 0;
  // Rosen bridges mainnet HNS, and only from a recovery-phrase wallet (the
  // backend refuses the rest).
  const refusal = !(profile?.kind === "mnemonic_hot" && profile.network === "mainnet")
    ? BRIDGE_WALLET_ONLY
    : !writeCap?.canWrite
      ? (writeCap?.reason ?? "Connect a node, Sync to read your coins, then unlock to send.")
      : spendable === 0
        ? BRIDGE_NO_COINS
        : null;

  return (
    <Card
      title="Bridge HNS"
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
      <p className="text-sm text-gray-600">
        Move HNS to Ergo, Ethereum, BNB Chain or Cardano through the Rosen Bridge, a third party.
        About an hour, no refund.
      </p>
      <GuideLink slug="sell-hns-on-another-chain" className="mt-2 inline-block" />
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
