import { ExternalLink, TriangleAlert } from "lucide-react";
import { Icon } from "./ui/Icon";
import { useState, useEffect, useMemo } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../lib/invoke";
import { useUiStore } from "../stores/ui";
import { useActiveProfile } from "../queries/wallet";
import {
  useNamebaseDomainWithdrawals,
  useNamebaseWithdrawals,
  useNamebaseRenewals,
  useWithdrawHns,
  namebaseStatus,
} from "../queries/namebase";
import { Button } from "./ui/Button";
import { Input } from "./ui/Input";
import { Badge } from "./ui/Badge";
import { Dialog } from "./ui/Dialog";
import { EmptyState } from "./ui/EmptyState";
import { NamebaseHistoryImport } from "./NamebaseHistoryImport";
import { mapError } from "../lib/errors";
import { formatDate, formatCount, formatHns, formatHnsAmount, truncate } from "../lib/utils";
import { doosToHnsDigits, parseHnsAmount } from "../lib/hnsAmount";
import { displayName, nameMatches } from "../lib/idn";
import { usePagination } from "../hooks/usePagination";
import { openExternal } from "../lib/openExternal";

/** Namebase's own guide to the legacy platform's closure. */
const NAMEBASE_SUNSET_GUIDE_URL = "https://www.namebase.io/blog?post=namebase-sunset-guide";

/**
 * The legacy custodial Namebase (sunset.namebase.io) closed on 2026-10-01 and
 * answers every API call with 410, so there is no session left to connect.
 * Shown in place of the old cookie form: re-pasting a cookie cannot help.
 */
function NamebaseShutDownNotice() {
  return (
    <div
      data-testid="namebase-shut-down"
      className="bg-amber-50 rounded-lg p-4 border border-amber-200 space-y-2"
    >
      <h3 className="text-sm font-semibold flex items-center gap-2">
        <Icon icon={TriangleAlert} size={15} />
        Legacy Namebase has shut down
      </h3>
      <p className="text-sm text-gray-700">
        The custodial Namebase platform (sunset.namebase.io) closed on 1 October 2026, so the wallet
        can no longer connect to it, list your domains there, or transfer and withdraw on your
        behalf.
      </p>
      <p className="text-sm text-gray-700">
        Names and HNS still held there can only be recovered through Namebase&apos;s manual recovery
        process, which involves extra verification and fees. Contact Namebase for it; this wallet
        cannot do it for you.
      </p>
      <p className="text-sm text-gray-700">
        History you exported earlier can still be imported below as a CSV.
      </p>
      <Button
        size="sm"
        variant="ghost"
        onClick={() => void openExternal(NAMEBASE_SUNSET_GUIDE_URL)}
        className="inline-flex items-center gap-1.5"
      >
        Read Namebase&apos;s sunset guide <Icon icon={ExternalLink} size={13} />
      </Button>
    </div>
  );
}

/** Whole days from now until an ISO date (negative = already past). */
function daysUntil(iso: string): number | null {
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return null;
  return Math.floor((t - Date.now()) / 86_400_000);
}

/** Expiry urgency color, matching the Portfolio Renewals thresholds. */
function expiryColor(days: number | null): string {
  if (days == null) return "text-gray-400";
  if (days < 30) return "text-red-600";
  if (days < 90) return "text-yellow-600";
  return "text-green-600";
}

interface NamebaseDomain {
  name: string;
  owner_id: string;
  owned_since: string;
  auto_renew_active: boolean;
  status: string;
}

interface NamebaseAccount {
  balance: { hns: number; btc: number };
  has2fa: boolean;
  withdrawalFeeHns: number;
  minimums?: { hns?: number; btc?: number };
}

export function NamebaseDashboard() {
  const qc = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const { data: activeProfile } = useActiveProfile();
  const walletAddress = activeProfile?.receiveAddress ?? null;
  const { data: domainTransfers = [] } = useNamebaseDomainWithdrawals();
  // Latest Namebase transfer status per domain, so the list mirrors Namebase.
  const transferByDomain = useMemo(() => {
    const m = new Map<string, string>();
    for (const t of domainTransfers) {
      if (t.domain && !m.has(t.domain)) m.set(t.domain, t.status);
    }
    return m;
  }, [domainTransfers]);
  const [importing, setImporting] = useState(false);
  const [selectedDomains, setSelectedDomains] = useState<Set<string>>(new Set());
  const [transferTarget, setTransferTarget] = useState<NamebaseDomain | null>(null);
  const [bulkTransferOpen, setBulkTransferOpen] = useState(false);
  const [transferPending, setTransferPending] = useState(false);
  // Editable destination for transfers/withdrawals — defaults to the user's
  // wallet (set when a modal opens) but can be changed to a third-party address.
  const [destInput, setDestInput] = useState("");
  const [withdrawOpen, setWithdrawOpen] = useState(false);
  const [withdrawAmount, setWithdrawAmount] = useState("");
  const withdrawHns = useWithdrawHns();

  const { data: nbStatus } = useQuery({
    queryKey: ["namebase", "status"],
    queryFn: () =>
      invoke<{
        connected: boolean;
        has_cookie: boolean;
        account?: NamebaseAccount;
        error?: string;
      }>("get_namebase_status"),
    retry: false,
    // Keep-alive: while connected, poll every ~10 minutes so leaving this
    // dashboard open extends the Namebase session and picks up any
    // server-side cookie rotation instead of letting it go stale silently.
    refetchInterval: (query) => (query.state.data?.connected ? 10 * 60 * 1000 : false),
  });

  const { data: domainsData } = useQuery({
    queryKey: ["namebase", "domains"],
    queryFn: () => invoke<{ domains: NamebaseDomain[] }>("fetch_namebase_domains"),
    enabled: nbStatus?.connected === true,
    retry: false,
  });

  const { data: stakedData } = useQuery({
    queryKey: ["namebase", "staked"],
    queryFn: () => invoke<{ stakedDomains: NamebaseDomain[] }>("fetch_namebase_staked"),
    enabled: nbStatus?.connected === true,
    retry: false,
  });

  const isConnected = nbStatus?.connected ?? false;
  const account = nbStatus?.account;
  const domains = domainsData?.domains || [];
  const stakedDomains = stakedData?.stakedDomains || [];

  // Namebase's renewal calendar (soonest-first). Lets the user renew/move a
  // custodial domain before it lapses mid-migration.
  const { data: renewals = [] } = useNamebaseRenewals(isConnected);
  const autoRenewByDomain = useMemo(() => {
    const m = new Map<string, boolean>();
    for (const d of domains) m.set(d.name, d.auto_renew_active);
    return m;
  }, [domains]);

  const handleDisconnect = async () => {
    try {
      await invoke("disconnect_namebase");
      showToast("Disconnected from Namebase", "success");
      qc.invalidateQueries({ queryKey: ["namebase"] });
    } catch (e) {
      showToast(mapError(e), "error");
    }
  };

  const handleImport = async () => {
    setImporting(true);
    try {
      const result: any = await invoke("import_from_namebase");
      showToast(`Imported ${result.imported} TLDs (${result.staked_count} staked)`, "success");
      qc.invalidateQueries({ queryKey: ["assets"] });
    } catch (e) {
      showToast(mapError(e), "error");
    } finally {
      setImporting(false);
    }
  };

  const toggleDomain = (name: string) => {
    setSelectedDomains((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  const toggleAll = () => {
    if (selectedDomains.size === domains.length) {
      setSelectedDomains(new Set());
    } else {
      setSelectedDomains(new Set(domains.map((d) => d.name)));
    }
  };

  const receiveAddress = walletAddress || null;

  // When a transfer/withdraw modal opens, default the destination to the wallet.
  useEffect(() => {
    if (transferTarget || bulkTransferOpen || withdrawOpen) {
      setDestInput(receiveAddress ?? "");
    }
    if (withdrawOpen) setWithdrawAmount("");
  }, [transferTarget, bulkTransferOpen, withdrawOpen, receiveAddress]);

  const dest = destInput.trim();
  const isThirdParty = dest.length > 0 && dest !== receiveAddress;

  // HNS withdrawal amounts are denominated in HNS (Namebase's create endpoint,
  // balance, fee, and minimum are all HNS — NOT dollarydoos). The user enters the
  // NET amount the recipient receives; Namebase's `amount` is the GROSS (debited
  // from balance) with the fee deducted, so we send `net + fee`. The net is read
  // exactly, as every money field is, and the sum is done in doos.
  const availableHns = account?.balance?.hns ?? 0;
  const feeHns = account?.withdrawalFeeHns ?? 0;
  const minHns = account?.minimums?.hns ?? 0;
  // Namebase reports these as JSON numbers of HNS: the nearest doo is the amount
  // the number stands for.
  const availableDoos = Math.round(availableHns * 1_000_000);
  const feeDoos = Math.round(feeHns * 1_000_000);
  const minDoos = Math.round(minHns * 1_000_000);
  const net = parseHnsAmount(withdrawAmount);
  const netDoos = "doos" in net ? net.doos : null;
  const withdrawAmountError = withdrawAmount.trim() && "error" in net ? net.error : null;
  const grossDoos = netDoos === null ? null : netDoos + feeDoos;
  const overBalance = grossDoos !== null && grossDoos > availableDoos;
  const amountValid = grossDoos !== null && grossDoos <= availableDoos && grossDoos >= minDoos;

  return (
    <div className="space-y-6">
      {isConnected && (
        <div className="flex justify-end">
          <div className="flex gap-2">
            <Button size="sm" onClick={handleImport} disabled={importing}>
              {importing ? "Importing..." : "Import All TLDs"}
            </Button>
            <Button size="sm" variant="ghost" onClick={handleDisconnect}>
              Logout
            </Button>
          </div>
        </div>
      )}

      {!isConnected ? (
        <NamebaseShutDownNotice />
      ) : (
        <>
          {/* Account Balance (custodial — held by Namebase, not the on-chain wallet) */}
          <div className="text-xs text-gray-400 mb-1">
            Custodial balance held by Namebase — separate from your on-chain wallet (the external
            explorer balance).
          </div>
          <div className="grid grid-cols-2 gap-4">
            <div className="bg-white rounded p-4 border border-gray-200">
              <div className="text-sm text-gray-500">HNS Balance</div>
              <div className="text-2xl font-bold">
                {account?.balance?.hns != null ? formatCount(account.balance.hns) : "—"}
              </div>
            </div>
            <div className="bg-white rounded p-4 border border-gray-200">
              <div className="text-sm text-gray-500">BTC Balance</div>
              <div className="text-2xl font-bold">
                {account?.balance?.btc != null ? formatCount(account.balance.btc) : "—"}
              </div>
            </div>
          </div>

          <div>
            <Button
              variant="primary"
              size="sm"
              onClick={() => setWithdrawOpen(true)}
              disabled={availableHns <= feeHns}
            >
              Withdraw HNS
            </Button>
            {availableHns <= feeHns && (
              <span className="ml-2 text-xs text-gray-400">Not enough balance to withdraw.</span>
            )}
          </div>

          {/* Domain Summary */}
          <div className="grid grid-cols-2 gap-4">
            <div className="bg-white rounded p-4 border border-gray-200">
              <div className="text-sm text-gray-500">Total Domains</div>
              <div className="text-2xl font-bold">{formatCount(domains.length)}</div>
            </div>
            <div className="bg-white rounded p-4 border border-gray-200">
              <div className="text-sm text-gray-500">Staked Domains</div>
              <div className="text-2xl font-bold text-purple-700">
                {formatCount(stakedDomains.length)}
              </div>
            </div>
          </div>

          {/* Staked domains table — enriched with withdrawable status */}
          {stakedDomains.length > 0 && (
            <div className="bg-white rounded p-4 border border-gray-200">
              <h3 className="text-sm font-semibold mb-3">
                Staked Domains ({formatCount(stakedDomains.length)})
              </h3>
              <p className="text-xs text-gray-500 mb-3">
                These domains are staked for subdomains and cannot be transferred until unstaked.
              </p>
              <div className="max-h-72 overflow-auto">
                <table className="w-full text-sm">
                  <thead>
                    <tr className="text-left text-gray-500 border-b">
                      <th className="py-1 pr-4">Name</th>
                      <th className="py-1 pr-4">Status</th>
                      <th className="py-1 pr-4">Withdrawable</th>
                      <th className="py-1 pr-4">Auto-Renew</th>
                      <th className="py-1">Owned Since</th>
                    </tr>
                  </thead>
                  <tbody>
                    {stakedDomains.map((d) => {
                      const withdrawable = (d as any).withdrawable === true;
                      return (
                        <tr key={d.name} className="border-t border-gray-100 hover:bg-gray-50">
                          <td className="py-1 pr-4 text-xs font-mono">.{displayName(d.name)}</td>
                          <td className="py-1 pr-4">
                            <Badge
                              variant={d.status === "locked_for_subdomains" ? "info" : "default"}
                            >
                              {d.status.replace(/_/g, " ")}
                            </Badge>
                          </td>
                          <td className="py-1 pr-4">
                            {withdrawable ? (
                              <Badge variant="success">Yes</Badge>
                            ) : (
                              <Badge variant="error">No (locked)</Badge>
                            )}
                          </td>
                          <td className="py-1 pr-4">{d.auto_renew_active ? "Yes" : "No"}</td>
                          <td className="py-1 text-xs text-gray-500">
                            {d.owned_since?.slice(0, 10)}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* Expiring soon — Namebase renewal calendar */}
          {renewals.length > 0 && (
            <div
              className="bg-white rounded p-4 border border-gray-200"
              data-testid="namebase-expiring"
            >
              <h3 className="text-sm font-semibold mb-1">
                Expiring soon ({formatCount(renewals.length)})
              </h3>
              <p className="text-xs text-gray-500 mb-3">
                These custodial domains expire soonest — renew on Namebase or move them out before
                they lapse. Names with auto-renew <strong>off</strong> are the highest risk.
              </p>
              <div className="max-h-72 overflow-auto">
                <table className="w-full text-sm">
                  <thead>
                    <tr className="text-left text-gray-500 border-b">
                      <th className="py-1 pr-4">Name</th>
                      <th className="py-1 pr-4">Expires</th>
                      <th className="py-1 pr-4">Block</th>
                      <th className="py-1">Auto-renew</th>
                    </tr>
                  </thead>
                  <tbody>
                    {renewals.map((r) => {
                      const days = daysUntil(r.estimated_date);
                      const autoRenew = autoRenewByDomain.get(r.domain);
                      return (
                        <tr key={r.domain} className="border-t border-gray-100 hover:bg-gray-50">
                          <td className="py-1 pr-4 text-xs font-mono">.{displayName(r.domain)}</td>
                          <td className={`py-1 pr-4 ${expiryColor(days)}`}>
                            {formatDate(r.estimated_date)}
                            {days != null && (
                              <span className="text-xs text-gray-400">
                                {" "}
                                ({days <= 0 ? "now" : `${days}d`})
                              </span>
                            )}
                          </td>
                          <td className="py-1 pr-4 text-xs text-gray-500 font-mono">
                            #{r.expire_block}
                          </td>
                          <td className="py-1">
                            {autoRenew === false ? (
                              <Badge variant="error">Off</Badge>
                            ) : autoRenew ? (
                              <Badge variant="success">On</Badge>
                            ) : (
                              <span className="text-xs text-gray-400">—</span>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* Bulk actions — acts on the Your Domains selection, so it sits directly
              above that table (not above the Expiring-soon panel). */}
          {selectedDomains.size > 0 && (
            <div className="flex items-center gap-3 bg-blue-50 border border-blue-200 rounded px-3 py-2">
              <span className="text-sm text-blue-700">
                {formatCount(selectedDomains.size)} selected
              </span>
              <Button size="sm" variant="primary" onClick={() => setBulkTransferOpen(true)}>
                Transfer Selected
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setSelectedDomains(new Set())}>
                Clear
              </Button>
            </div>
          )}

          {/* Domain List */}
          {domains.length > 0 && (
            <div className="bg-white rounded p-4 border border-gray-200">
              <h3 className="text-sm font-semibold mb-3">
                Your Domains ({formatCount(domains.length)})
              </h3>
              <div className="max-h-96 overflow-auto">
                <table className="w-full text-sm">
                  <thead>
                    <tr className="text-left text-gray-500 border-b">
                      <th className="py-1 pr-4 w-8">
                        <input
                          type="checkbox"
                          checked={selectedDomains.size === domains.length && domains.length > 0}
                          onChange={toggleAll}
                        />
                      </th>
                      <th className="py-1 pr-4">Name</th>
                      <th className="py-1 pr-4">Status</th>
                      <th className="py-1 pr-4">Auto-Renew</th>
                      <th className="py-1 pr-4">Owned Since</th>
                      <th className="py-1 w-20">Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {domains.map((d) => {
                      const isStaked = stakedDomains.some((s) => s.name === d.name);
                      return (
                        <tr key={d.name} className="border-t border-gray-100 hover:bg-gray-50">
                          <td className="py-1 pr-4">
                            <input
                              type="checkbox"
                              checked={selectedDomains.has(d.name)}
                              onChange={() => toggleDomain(d.name)}
                            />
                          </td>
                          <td className="py-1 pr-4 text-xs font-mono">.{displayName(d.name)}</td>
                          <td className="py-1 pr-4">
                            {isStaked ? (
                              <Badge variant="warning">Staked</Badge>
                            ) : (
                              <Badge>{d.status}</Badge>
                            )}
                          </td>
                          <td className="py-1 pr-4">{d.auto_renew_active ? "Yes" : "No"}</td>
                          <td className="py-1 pr-4 text-xs text-gray-500">
                            {d.owned_since?.slice(0, 10)}
                          </td>
                          <td className="py-1">
                            {transferByDomain.has(d.name) ? (
                              (() => {
                                // Show Namebase's own live status for the transfer.
                                const status = transferByDomain.get(d.name)!;
                                const { label, tone } = namebaseStatus(status);
                                return (
                                  <Badge variant={tone} title={status}>
                                    {label}
                                  </Badge>
                                );
                              })()
                            ) : (
                              <Button
                                size="sm"
                                variant="secondary"
                                onClick={() => setTransferTarget(d)}
                              >
                                Transfer
                              </Button>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </>
      )}

      {/* Single Transfer Modal */}
      <Dialog
        open={!!transferTarget}
        onClose={() => setTransferTarget(null)}
        title={`Transfer .${transferTarget ? displayName(transferTarget.name) : ""}`}
      >
        <div className="space-y-3">
          <p className="text-sm text-gray-600">
            Transfer <strong>.{transferTarget ? displayName(transferTarget.name) : ""}</strong> from
            Namebase to an HNS address.
          </p>
          <div>
            <Input
              label="Destination address"
              value={destInput}
              onChange={(e) => setDestInput(e.target.value)}
              placeholder="hs1…"
            />
            <div className="mt-1 flex items-center justify-between text-xs text-gray-500">
              <span>Defaults to your wallet — change it to transfer to a third party.</span>
              {receiveAddress && dest !== receiveAddress && (
                <button
                  type="button"
                  className="text-blue-600 hover:underline"
                  onClick={() => setDestInput(receiveAddress)}
                >
                  Use my wallet
                </button>
              )}
            </div>
          </div>
          {isThirdParty && (
            <div className="bg-amber-50 border border-amber-300 rounded p-2 text-xs text-amber-800">
              Transferring to an address <strong>outside this wallet</strong>. Double-check it —
              Namebase withdrawals are irreversible.
            </div>
          )}
          <div className="bg-yellow-50 border border-yellow-200 rounded p-2 text-xs text-yellow-800">
            This will initiate a transfer on Namebase. The domain will appear at the destination
            after blockchain confirmation.
          </div>
          <div className="flex gap-2 justify-end">
            <Button variant="ghost" onClick={() => setTransferTarget(null)}>
              Cancel
            </Button>
            <Button
              variant="primary"
              disabled={!dest || transferPending}
              onClick={async () => {
                if (!transferTarget || !dest) return;
                setTransferPending(true);
                try {
                  await invoke("namebase_transfer_domain", {
                    name: transferTarget.name,
                    address: dest,
                  });
                  showToast(
                    `Transfer initiated for .${displayName(transferTarget.name)}`,
                    "success",
                  );
                  setTransferTarget(null);
                  qc.invalidateQueries({ queryKey: ["namebase-withdrawals"] });
                  qc.invalidateQueries({ queryKey: ["namebase-domain-withdrawals"] });
                } catch (e) {
                  showToast(mapError(e), "error");
                } finally {
                  setTransferPending(false);
                }
              }}
            >
              {transferPending ? "Transferring..." : "Confirm Transfer"}
            </Button>
          </div>
        </div>
      </Dialog>

      {/* Bulk Transfer Modal */}
      <Dialog
        open={bulkTransferOpen}
        onClose={() => setBulkTransferOpen(false)}
        title={`Transfer ${formatCount(selectedDomains.size)} domains`}
      >
        <div className="space-y-3">
          <p className="text-sm text-gray-600">
            Transfer <strong>{formatCount(selectedDomains.size)}</strong> domains from Namebase to
            an HNS address.
          </p>
          <div className="text-xs text-amber-800 bg-amber-50 border border-amber-200 rounded p-2 flex gap-1.5">
            <Icon icon={TriangleAlert} size={14} className="text-amber-700 mt-px" />
            <span>
              Beta — transfers are irreversible. Move <strong>one</strong> domain first and confirm
              it arrives before transferring the rest.
            </span>
          </div>
          <div>
            <Input
              label="Destination address"
              value={destInput}
              onChange={(e) => setDestInput(e.target.value)}
              placeholder="hs1…"
            />
            <div className="mt-1 flex items-center justify-between text-xs text-gray-500">
              <span>All selected domains go to this address. Defaults to your wallet.</span>
              {receiveAddress && dest !== receiveAddress && (
                <button
                  type="button"
                  className="text-blue-600 hover:underline"
                  onClick={() => setDestInput(receiveAddress)}
                >
                  Use my wallet
                </button>
              )}
            </div>
          </div>
          {isThirdParty && (
            <div className="bg-amber-50 border border-amber-300 rounded p-2 text-xs text-amber-800">
              Transferring to an address <strong>outside this wallet</strong>. Double-check it —
              Namebase withdrawals are irreversible.
            </div>
          )}
          <div className="text-sm text-gray-600">
            <p className="mb-2">
              <strong>Selected domains ({formatCount(selectedDomains.size)}):</strong>
            </p>
            <div className="max-h-32 overflow-auto bg-gray-50 rounded p-2 text-xs font-mono">
              {Array.from(selectedDomains)
                .map((name) => `.${displayName(name)}`)
                .join(", ")}
            </div>
          </div>
          <div className="bg-yellow-50 border border-yellow-200 rounded p-2 text-xs text-yellow-800">
            Each domain transfer will be initiated on Namebase. Domains will appear at the
            destination after blockchain confirmation.
          </div>
          <div className="flex gap-2 justify-end">
            <Button variant="ghost" onClick={() => setBulkTransferOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="primary"
              disabled={!dest || transferPending}
              onClick={async () => {
                if (!dest) return;
                setTransferPending(true);
                let successCount = 0;
                let failCount = 0;
                for (const name of selectedDomains) {
                  try {
                    await invoke("namebase_transfer_domain", { name, address: dest });
                    successCount++;
                  } catch {
                    failCount++;
                  }
                }
                showToast(
                  `Transferred ${successCount} domains${failCount > 0 ? `, ${failCount} failed` : ""}`,
                  failCount > 0 ? "error" : "success",
                );
                setBulkTransferOpen(false);
                setSelectedDomains(new Set());
                setTransferPending(false);
                qc.invalidateQueries({ queryKey: ["namebase-withdrawals"] });
                qc.invalidateQueries({ queryKey: ["namebase-domain-withdrawals"] });
              }}
            >
              {transferPending
                ? "Transferring..."
                : `Transfer ${formatCount(selectedDomains.size)} Domains`}
            </Button>
          </div>
        </div>
      </Dialog>

      {/* Withdraw HNS Modal */}
      <Dialog open={withdrawOpen} onClose={() => setWithdrawOpen(false)} title="Withdraw HNS">
        <div className="space-y-3">
          <p className="text-sm text-gray-600">
            Withdraw HNS from your Namebase balance to an HNS address.
          </p>
          <div>
            <Input
              label="Amount to send (HNS)"
              inputMode="decimal"
              autoComplete="off"
              value={withdrawAmount}
              onChange={(e) => setWithdrawAmount(e.target.value)}
              placeholder="0.0"
            />
            {withdrawAmountError && (
              <div className="mt-1 text-xs text-red-600" data-testid="withdraw-amount-error">
                {withdrawAmountError}
              </div>
            )}
            <div className="mt-1 flex items-center justify-between text-xs text-gray-500">
              <span>
                The recipient receives this amount; the {formatCount(feeHns)} HNS network fee is
                added on top. Available: {formatCount(availableHns)} HNS.
              </span>
              <button
                type="button"
                className="text-blue-600 hover:underline"
                onClick={() =>
                  setWithdrawAmount(doosToHnsDigits(Math.max(availableDoos - feeDoos, 0)))
                }
              >
                Max
              </button>
            </div>
          </div>

          {/* Fee breakdown — make the fee explicit. */}
          {netDoos !== null && grossDoos !== null && (
            <div className="bg-gray-50 border border-gray-200 rounded p-3 text-sm space-y-1">
              <div className="flex justify-between text-gray-600">
                <span>Send to recipient</span>
                <span className="font-mono">{formatHns(netDoos)} HNS</span>
              </div>
              <div className="flex justify-between text-gray-600">
                <span>Network fee</span>
                <span className="font-mono">+ {formatHns(feeDoos)} HNS</span>
              </div>
              <div className="flex justify-between font-semibold text-gray-900 border-t border-gray-200 pt-1">
                <span>Total debited</span>
                <span className="font-mono">{formatHns(grossDoos)} HNS</span>
              </div>
            </div>
          )}
          {overBalance && (
            <div className="bg-red-50 border border-red-300 rounded p-2 text-xs text-red-800">
              Not enough balance — need {formatHns(grossDoos)} HNS including the{" "}
              {formatCount(feeHns)} HNS fee (available {formatCount(availableHns)} HNS).
            </div>
          )}
          <div>
            <Input
              label="Destination address"
              value={destInput}
              onChange={(e) => setDestInput(e.target.value)}
              placeholder="hs1…"
            />
            <div className="mt-1 flex items-center justify-between text-xs text-gray-500">
              <span>Defaults to your wallet — change it to withdraw to a third party.</span>
              {receiveAddress && dest !== receiveAddress && (
                <button
                  type="button"
                  className="text-blue-600 hover:underline"
                  onClick={() => setDestInput(receiveAddress)}
                >
                  Use my wallet
                </button>
              )}
            </div>
          </div>
          {isThirdParty && (
            <div className="bg-amber-50 border border-amber-300 rounded p-2 text-xs text-amber-800">
              Withdrawing to an address <strong>outside this wallet</strong>. Double-check it —
              Namebase withdrawals are irreversible.
            </div>
          )}
          <div className="flex gap-2 justify-end">
            <Button variant="ghost" onClick={() => setWithdrawOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="primary"
              disabled={!amountValid || !dest || withdrawHns.isPending}
              onClick={async () => {
                if (!amountValid || netDoos === null || grossDoos === null || !dest) return;
                try {
                  // Namebase's `amount` is the GROSS (HNS) debited; recipient gets
                  // gross − fee. The user entered the net, so send net + fee.
                  await withdrawHns.mutateAsync({
                    address: dest,
                    amount: doosToHnsDigits(grossDoos),
                  });
                  showToast(
                    `Withdrawal of ${formatHns(netDoos)} HNS requested (+${formatHns(feeDoos)} HNS fee)`,
                    "success",
                  );
                  setWithdrawOpen(false);
                } catch (e) {
                  showToast(mapError(e), "error");
                }
              }}
            >
              {withdrawHns.isPending ? "Requesting…" : "Withdraw"}
            </Button>
          </div>
        </div>
      </Dialog>

      {/* Recent activity (domain transfers) + standalone HNS withdrawals table */}
      {isConnected && (
        <>
          <RecentActivity />
          <HnsWithdrawals />
        </>
      )}

      {/* Imported Namebase account history — always visible (file upload works offline) */}
      <NamebaseHistoryImport />
    </div>
  );
}

const RECENT_ACTIVITY_PAGE_SIZE = 10;

/**
 * Small pager control shared by the Namebase Dashboard's paginated tables.
 * Mirrors the Pager pattern used in ActivityView so the two feel identical.
 */
function Pager({
  page,
  totalPages,
  startRow,
  endRow,
  totalRows,
  onGoTo,
}: {
  page: number;
  totalPages: number;
  startRow: number;
  endRow: number;
  totalRows: number;
  onGoTo: (n: number) => void;
}) {
  const canPrev = page > 1;
  const canNext = page < totalPages;
  const btn =
    "text-blue-600 hover:underline disabled:opacity-40 disabled:cursor-not-allowed disabled:no-underline";
  return (
    <div className="flex items-center justify-between mt-3 text-sm text-gray-500">
      <div>
        Rows {startRow}–{endRow} of {totalRows}
      </div>
      <div className="flex items-center gap-4">
        <button type="button" className={btn} disabled={!canPrev} onClick={() => onGoTo(page - 1)}>
          ← Prev
        </button>
        <span className="text-gray-600">
          Page {page} of {totalPages}
        </span>
        <button type="button" className={btn} disabled={!canNext} onClick={() => onGoTo(page + 1)}>
          Next →
        </button>
      </div>
    </div>
  );
}

/**
 * Recent activity: paginated domain-transfer history with a name+address
 * search box. Renders `RECENT_ACTIVITY_PAGE_SIZE` rows per page.
 */
function RecentActivity() {
  const { data: domainTransfers = [], isLoading } = useNamebaseDomainWithdrawals();
  const { data: profile } = useActiveProfile();
  const myAddress = profile?.receiveAddress ?? null;

  const [search, setSearch] = useState("");

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return domainTransfers;
    return domainTransfers.filter(
      (t) =>
        // Search hits both the raw punycode form AND the decoded Unicode
        // form of the domain — the user sees `.сбер` (via `displayName`),
        // so typing "сбер" MUST find the row even when the stored value
        // is `xn--90ai7ab`.
        nameMatches(t.domain, q) || (t.destination_address ?? "").toLowerCase().includes(q),
    );
  }, [domainTransfers, search]);

  const { page, setPage, pageRows, totalRows, totalPages, pageStart, pageEnd } = usePagination(
    filtered,
    RECENT_ACTIVITY_PAGE_SIZE,
  );

  return (
    <div className="bg-white rounded p-4 border border-gray-200">
      <div className="flex items-center justify-between mb-3 gap-2 flex-wrap">
        <div className="text-sm font-semibold text-gray-700">
          Recent activity ({domainTransfers.length})
        </div>
        <Input
          inputSize="md"
          className="w-64 border-gray-200"
          placeholder="Search by name or address…"
          value={search}
          onChange={(e) => {
            setSearch(e.target.value);
            setPage(1);
          }}
          aria-label="Search domain transfers"
          data-testid="namebase-recent-activity-search"
        />
      </div>

      <div>
        <h4 className="text-xs font-medium text-gray-500 mb-2">Domain transfers</h4>
        {isLoading ? (
          <div className="text-sm text-gray-400 py-2 text-center">Loading…</div>
        ) : domainTransfers.length === 0 ? (
          <EmptyState
            title="No transfers yet"
            description="Transfer a domain above and it'll appear here with live status."
          />
        ) : totalRows === 0 ? (
          <div className="text-sm text-gray-400 py-2 text-center">
            No transfers match your search.
          </div>
        ) : (
          <>
            <table className="w-full text-sm">
              <thead>
                <tr className="text-left text-gray-500 border-b">
                  <th className="py-1 pr-4">Domain</th>
                  <th className="py-1 pr-4">Destination</th>
                  <th className="py-1 pr-4">Status</th>
                  <th className="py-1">Updated</th>
                </tr>
              </thead>
              <tbody>
                {pageRows.map((t) => {
                  const { label, tone } = namebaseStatus(t.status);
                  return (
                    <tr
                      key={t.id ?? t.domain}
                      className="border-t border-gray-100 hover:bg-gray-50"
                    >
                      <td className="py-1 pr-4 text-xs font-mono">.{displayName(t.domain)}</td>
                      <td className="py-1 pr-4 font-mono text-xs text-gray-500">
                        {t.destination_address ? truncate(t.destination_address, 16) : "—"}
                        {!!myAddress && t.destination_address === myAddress && (
                          <span className="ml-1 text-gray-400">(your wallet)</span>
                        )}
                      </td>
                      <td className="py-1 pr-4">
                        <Badge variant={tone} title={t.status_note ?? undefined}>
                          {label}
                        </Badge>
                      </td>
                      <td className="py-1 text-xs text-gray-500">
                        {t.updated_at || t.created_at
                          ? formatDate(t.updated_at || t.created_at)
                          : "—"}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {totalRows > RECENT_ACTIVITY_PAGE_SIZE && (
              <Pager
                page={page}
                totalPages={totalPages}
                startRow={pageStart + 1}
                endRow={pageEnd}
                totalRows={totalRows}
                onGoTo={setPage}
              />
            )}
          </>
        )}
      </div>
    </div>
  );
}

/**
 * Standalone HNS withdrawals table with pagination. Deliberately has no
 * search — withdrawals carry only amount/address/status, and users
 * consistently locate withdrawals by scrolling recency, not by search.
 */
function HnsWithdrawals() {
  const { data: withdrawals = [] } = useNamebaseWithdrawals();
  const { data: profile } = useActiveProfile();
  const myAddress = profile?.receiveAddress ?? null;
  const hnsWithdrawals = useMemo(
    () => withdrawals.filter((w) => w.currency?.toLowerCase() === "hns"),
    [withdrawals],
  );

  const { page, setPage, pageRows, totalRows, totalPages, pageStart, pageEnd } = usePagination(
    hnsWithdrawals,
    RECENT_ACTIVITY_PAGE_SIZE,
  );

  return (
    <div className="bg-white rounded p-4 border border-gray-200">
      <div className="text-sm font-semibold text-gray-700 mb-3">
        HNS withdrawals ({hnsWithdrawals.length})
      </div>
      {totalRows === 0 ? (
        <EmptyState
          title="No withdrawals yet"
          description="Use 'Withdraw HNS' above to move funds to an address."
        />
      ) : (
        <>
          <table className="w-full text-sm">
            <thead>
              <tr className="text-left text-gray-500 border-b">
                <th className="py-1 pr-4">Amount</th>
                <th className="py-1 pr-4">Destination</th>
                <th className="py-1 pr-4">Status</th>
                <th className="py-1">Date</th>
              </tr>
            </thead>
            <tbody>
              {pageRows.map((w) => {
                const { label, tone } = namebaseStatus(w.status);
                return (
                  <tr key={w.id} className="border-t border-gray-100 hover:bg-gray-50">
                    <td className="py-1 pr-4 text-xs font-mono">
                      {formatHnsAmount(Number(w.amount) || 0)} HNS
                    </td>
                    <td className="py-1 pr-4 font-mono text-xs text-gray-500">
                      {w.destination_address ? truncate(w.destination_address, 16) : "—"}
                      {!!myAddress && w.destination_address === myAddress && (
                        <span className="ml-1 text-gray-400">(your wallet)</span>
                      )}
                    </td>
                    <td className="py-1 pr-4">
                      <Badge variant={tone} title={w.status_note ?? undefined}>
                        {label}
                      </Badge>
                    </td>
                    <td className="py-1 text-xs text-gray-500">
                      {w.created_at ? formatDate(w.created_at) : "—"}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          {totalRows > RECENT_ACTIVITY_PAGE_SIZE && (
            <Pager
              page={page}
              totalPages={totalPages}
              startRow={pageStart + 1}
              endRow={pageEnd}
              totalRows={totalRows}
              onGoTo={setPage}
            />
          )}
        </>
      )}
    </div>
  );
}
