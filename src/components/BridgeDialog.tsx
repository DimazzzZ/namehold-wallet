import { TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Icon } from "./ui/Icon";
import { Button } from "./ui/Button";
import { Dialog } from "./ui/Dialog";
import { FeeRateOverride } from "./ui/FeeRateOverride";
import { Input } from "./ui/Input";
import { Select } from "./ui/Select";
import { UnlockButton } from "./UnlockButton";
import { formatHns } from "../lib/utils";
import { parseHnsAmount } from "../lib/hnsAmount";
import { parseFeeRateArg } from "../lib/feeRate";
import { mapError, unwrapStaged } from "../lib/errors";
import { useDraftRunner } from "../queries/useDraftRunner";
import {
  BRIDGE_TARGETS,
  bridgeChainLabel,
  dexLabel,
  useBridgeQuote,
  useBuildBridgeDraft,
  useRosenMarkets,
  type BridgeTarget,
} from "../queries/rosen";
import { useUiStore } from "../stores/ui";
import type { TxDraftSummary } from "../types";

const QUOTE_DEBOUNCE_MS = 400;

/**
 * Bridge HNS out through Rosen: chain, address and amount, Rosen's live quote,
 * then a review whose draft's fate `useDraftRunner` owns, as in Send. The
 * secure window shows the exact fees the build read again.
 */
export function BridgeDialog({
  onClose,
  profileId,
  unlocked,
  spendable,
}: {
  onClose: () => void;
  profileId: string;
  unlocked: boolean;
  spendable: number;
}) {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const runner = useDraftRunner();
  const build = useBuildBridgeDraft();

  const [target, setTarget] = useState<BridgeTarget>("ergo");
  const [address, setAddress] = useState("");
  const [amount, setAmount] = useState("");
  const [feeRate, setFeeRate] = useState("");
  const [draft, setDraft] = useState<TxDraftSummary | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // An empty field still asks for a quote, so the minimum shows before typing.
  const parsed = parseHnsAmount(amount);
  const doos = !amount.trim() ? 0 : "doos" in parsed ? parsed.doos : null;
  const [quotedDoos, setQuotedDoos] = useState<number | null>(doos);
  useEffect(() => {
    const t = setTimeout(() => setQuotedDoos(doos), QUOTE_DEBOUNCE_MS);
    return () => clearTimeout(t);
  }, [doos]);
  const quote = useBridgeQuote(target, quotedDoos);
  // A quote for another amount or chain (typing, debounce) is not this one.
  const q =
    quote.data && quote.data.amount === doos && quote.data.target === target ? quote.data : null;
  const chain = bridgeChainLabel(target);
  // Display only: a price never reaches the transaction.
  const market =
    useRosenMarkets(profileId).data?.chains.find((c) => c.target === target)?.market ?? null;
  const worstFees = q ? q.worstBridgeFee + q.worstNetworkFee : 0;

  const amountError = !amount.trim()
    ? null
    : "error" in parsed
      ? parsed.error
      : parsed.doos > spendable
        ? "Amount exceeds your spendable balance"
        : null;
  const belowMinimum = q != null && doos != null && doos > 0 && doos < q.minimum;

  const close = () => {
    void runner.abandon(draft?.id);
    onClose();
  };

  const handleReview = async () => {
    if (doos == null) return;
    setError(null);
    try {
      setDraft(
        await build.mutateAsync({
          target,
          toAddress: address.trim(),
          valueDoos: doos,
          feeRate: parseFeeRateArg(feeRate) ?? undefined,
        }),
      );
    } catch (e) {
      setError(mapError(e));
    }
  };

  const handleSend = async () => {
    if (!draft) return;
    setSubmitting(true);
    setError(null);
    try {
      const result = await runner.send(draft.id, profileId, unlocked, { keepOnFailure: true });
      showToast(`Bridge sent ${result.txid.slice(0, 12)}… · follow it in Activity`, "success");
      qc.invalidateQueries({ queryKey: ["wallet"] });
      onClose();
    } catch (e) {
      setError(mapError(unwrapStaged(e)));
      setSubmitting(false);
    }
  };

  const errorBox = (testId: string, text: string) => (
    <div
      className="bg-red-50 border border-red-300 rounded p-2 text-xs text-red-800"
      role="alert"
      data-testid={testId}
    >
      {text}
    </div>
  );

  return (
    <Dialog open onClose={close} title="Bridge HNS">
      {!draft ? (
        <div className="space-y-3">
          <div
            className="bg-yellow-50 border border-yellow-200 rounded p-2 text-xs text-yellow-800 space-y-1"
            data-testid="bridge-help"
          >
            <p>
              Rosen is a third-party bridge. Its guards hold the HNS you lock, and 6 of 10 must
              agree to pay it out on the other chain. There is a minimum, it takes a few hours, up
              to about 5 while the guards sign, and there is no refund.
            </p>
            <p>
              The bridge may charge more if Rosen changes its fee before it processes the transfer.
              To bring it back to HNS, bridge it on the other chain with that chain&apos;s wallet.
            </p>
          </div>
          <Select
            label="To chain"
            options={BRIDGE_TARGETS}
            value={target}
            onChange={(e) => setTarget(e.target.value as BridgeTarget)}
          />
          <Input
            label="Address on that chain"
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            autoComplete="off"
          />
          <div>
            <Input
              label="Amount (HNS)"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              placeholder="10.0"
              inputMode="decimal"
              autoComplete="off"
            />
            {amountError && <div className="mt-1 text-xs text-red-600">{amountError}</div>}
          </div>
          {quote.isError ? (
            errorBox("bridge-quote-error", mapError(quote.error))
          ) : q ? (
            <div className="bg-gray-50 rounded p-3 text-sm space-y-1" data-testid="bridge-quote">
              <div className="flex justify-between text-gray-500">
                <span>Minimum</span>
                <span className="font-mono">{formatHns(q.minimum)} HNS</span>
              </div>
              <div className="flex justify-between text-gray-500">
                <span>Bridge fee</span>
                <span className="font-mono">{formatHns(q.bridgeFee)} HNS</span>
              </div>
              <div className="flex justify-between text-gray-500">
                <span>Network fee on {chain}</span>
                <span className="font-mono">{formatHns(q.networkFee)} HNS</span>
              </div>
              {q.amount > 0 && !belowMinimum && (
                <div className="pt-1 border-t border-gray-200 mt-1 font-medium">
                  You receive ≈ {formatHns(q.receive)} HNS on {chain}
                  {market && (
                    <div className="text-xs font-normal text-gray-500">
                      ≈ $
                      {((q.receive / 1_000_000) * market.priceUsd).toLocaleString("en-US", {
                        minimumFractionDigits: 2,
                        maximumFractionDigits: 2,
                      })}{" "}
                      at the {dexLabel(market.dex)} price, before the pool&apos;s slippage
                    </div>
                  )}
                </div>
              )}
              {worstFees > q.bridgeFee + q.networkFee && (
                <div className="text-xs text-amber-800 pt-1" data-testid="bridge-worst-fees">
                  If Rosen&apos;s fee changes before it processes this, it may charge up to{" "}
                  {formatHns(worstFees)} HNS in fees. The minimum covers that.
                </div>
              )}
            </div>
          ) : (
            doos != null && <div className="text-xs text-gray-500">Reading Rosen&apos;s fees…</div>
          )}
          <FeeRateOverride value={feeRate} onChange={setFeeRate} />
          {error && errorBox("bridge-error", error)}
          {belowMinimum && (
            <div
              className="text-xs text-amber-800 bg-amber-50 border border-amber-200 rounded p-2"
              data-testid="bridge-reason"
            >
              Rosen bridges at least {formatHns(q.minimum)} HNS now: a smaller amount would not
              cover its fees.
            </div>
          )}
          <div className="flex gap-2 justify-end">
            <Button variant="ghost" onClick={close}>
              Cancel
            </Button>
            <Button
              variant="primary"
              onClick={() => void handleReview()}
              disabled={
                !address.trim() ||
                quote.isError ||
                !q ||
                q.amount <= 0 ||
                belowMinimum ||
                !!amountError ||
                build.isPending
              }
            >
              {build.isPending ? "Building…" : "Review"}
            </Button>
          </div>
        </div>
      ) : (
        <div className="space-y-3" data-testid="bridge-review">
          <div className="bg-gray-50 rounded p-3 text-sm space-y-1">
            <div className="flex justify-between">
              <span>Amount locked</span>
              <span className="font-mono">{formatHns(doos)} HNS</span>
            </div>
            <div className="flex justify-between text-gray-500">
              <span>Transaction fee</span>
              <span className="font-mono">{formatHns(draft.summary?.feeDoos ?? 0)} HNS</span>
            </div>
            {/* The full address, never truncated: it is where the HNS ends up. */}
            <div className="pt-1 border-t border-gray-200 mt-1">
              <div className="text-gray-500 mb-0.5">To on {chain}</div>
              <div className="font-mono text-xs break-all">{address.trim()}</div>
            </div>
          </div>
          <div className="text-xs text-amber-800 bg-amber-50 border border-amber-200 rounded p-2 flex gap-1.5">
            <Icon icon={TriangleAlert} size={14} className="mt-px" />
            <span>
              The secure window shows the fees Rosen charges now. Check them: once sent, there is no
              refund.
            </span>
          </div>
          {error && errorBox("bridge-error", `Not sent. ${error} Your coins were not moved.`)}
          {!unlocked && !error && (
            <div className="bg-blue-50 border border-blue-200 rounded p-2 text-xs text-blue-800 flex items-center justify-between gap-2">
              <span>You&apos;ll be asked for your passphrase in a secure window to sign.</span>
              <UnlockButton size="sm" variant="secondary" />
            </div>
          )}
          <div className="flex gap-2 justify-end">
            <Button
              variant="ghost"
              onClick={() => {
                void runner.abandon(draft.id);
                setDraft(null);
                setError(null);
              }}
              disabled={submitting}
            >
              Back
            </Button>
            <Button variant="ghost" onClick={close} disabled={submitting}>
              Cancel
            </Button>
            <Button variant="danger" onClick={() => void handleSend()} disabled={submitting}>
              {submitting ? "Sending…" : error ? "Retry Sign & Broadcast" : "Sign & Broadcast"}
            </Button>
          </div>
        </div>
      )}
    </Dialog>
  );
}
