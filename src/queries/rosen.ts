import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../lib/invoke";
import type { TxDraftSummary } from "../types";

/** A chain Rosen bridges HNS to, by its name in Rosen's API. */
export type BridgeTarget = "ergo" | "cardano" | "ethereum" | "binance";

export const BRIDGE_TARGETS: { value: BridgeTarget; label: string }[] = [
  { value: "ergo", label: "Ergo" },
  { value: "cardano", label: "Cardano" },
  { value: "ethereum", label: "Ethereum" },
  { value: "binance", label: "BNB Chain" },
];

/** A chain's name as a user reads it; Rosen's own name when it is not one of ours. */
export const bridgeChainLabel = (chain: string): string =>
  BRIDGE_TARGETS.find((t) => t.value === chain)?.label ?? chain;

/**
 * What bridging `amount` costs now, all in doos. Only to show: the build reads it again.
 * `bridgeFee` and `networkFee` are what the transaction declares; `worst*` are the most
 * Rosen may charge instead, which only raise `minimum`.
 */
export interface BridgeQuote {
  target: BridgeTarget;
  amount: number;
  bridgeFee: number;
  networkFee: number;
  worstBridgeFee: number;
  worstNetworkFee: number;
  minimum: number;
  receive: number;
}

/** Rosen's event for a sent bridge. */
export interface BridgeStatus {
  status: string;
  toChain: string;
  paymentTxId: string | null;
  url: string;
}

export function useBridgeQuote(target: BridgeTarget, valueDoos: number | null) {
  return useQuery({
    queryKey: ["rosen", "quote", target, valueDoos],
    queryFn: () => invoke<BridgeQuote>("rosen_bridge_quote", { target, valueDoos }),
    enabled: valueDoos != null,
    retry: false,
  });
}

export function useBuildBridgeDraft() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (a: {
      target: BridgeTarget;
      toAddress: string;
      valueDoos: number;
      feeRate?: number;
    }) =>
      invoke<TxDraftSummary>("build_bridge_hns_draft", {
        target: a.target,
        toAddress: a.toAddress,
        valueDoos: a.valueDoos,
        feeRate: a.feeRate ?? null,
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["wallet"] }),
  });
}

/** Rosen's status of a sent bridge, read every 2 minutes until it completes. */
export function useBridgeStatus(draftId: string | null, sent: boolean) {
  return useQuery({
    queryKey: ["rosen", "status", draftId],
    queryFn: () => invoke<BridgeStatus | null>("rosen_bridge_status", { draftId }),
    enabled: sent && draftId != null,
    refetchInterval: (q) => (q.state.data?.status === "COMPLETED" ? false : 120_000),
    retry: false,
  });
}

/** The deepest DEX pool of Rosen's wrapped HNS on one chain. */
export interface BridgeMarket {
  /** DexScreener's DEX id, e.g. `pancakeswap`. */
  dex: string;
  pairUrl: string;
  priceUsd: number;
  liquidityUsd: number;
}

/**
 * One chain on the bridge card. Fees are null when they did not read (see
 * `feeError`); `market` null with no `marketError` means no DEX price was found.
 */
export interface BridgeChainMarket {
  target: BridgeTarget;
  /** False for a chain whose price is never looked up. */
  tracked: boolean;
  networkFee: number | null;
  bridgeFee: number | null;
  ratioBp: number | null;
  minimum: number | null;
  market: BridgeMarket | null;
  marketError: string | null;
}

export interface BridgeMarkets {
  chains: BridgeChainMarket[];
  feeError: string | null;
  hnsUsd: number | null;
  hnsUsdError: string | null;
}

/**
 * Fees and prices for the bridge card; prices are estimates and never reach a
 * transaction. Keyed by the active wallet: its fees (or why they do not read)
 * are that wallet's.
 */
export function useRosenMarkets(profileId: string | undefined) {
  return useQuery({
    queryKey: ["rosen", "markets", profileId],
    queryFn: () => invoke<BridgeMarkets>("rosen_markets"),
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
    retry: false,
  });
}

const DEX_NAMES: Record<string, string> = { pancakeswap: "PancakeSwap", uniswap: "Uniswap" };

/** A DEX's name as a user reads it. */
export const dexLabel = (dex: string): string =>
  DEX_NAMES[dex] ?? dex.charAt(0).toUpperCase() + dex.slice(1);

/** A small dollar price with three significant digits: `$0.00142`. */
export const usdPrice = (usd: number): string => `$${Number(usd.toPrecision(3))}`;

/** A dollar amount in short form: `$1.1k`. */
export const usdShort = (usd: number): string =>
  "$" +
  usd.toLocaleString("en-US", { notation: "compact", maximumFractionDigits: 1 }).toLowerCase();

/** How far `price` sits from HNS's own price: `+35%`, `−12%`. */
export const premiumText = (price: number, hnsUsd: number): string => {
  const pct = Math.round((price / hnsUsd - 1) * 100);
  return `${pct >= 0 ? "+" : "−"}${Math.abs(pct)}%`;
};
