import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../lib/invoke";
import type { NodeMode } from "../types";

/** Status of the hsd node. `connected` (RPC answers) is the authoritative signal. */
export interface NodeStatus {
  binary: string;
  binary_found: boolean;
  /**
   * Where `binary` comes from (spec 2026-12-08 R8): the `hsd_path` setting,
   * the bundle Namehold downloaded, an hsd found on this computer, or none
   * found. Optional: older backends never send it.
   */
  binary_source?: "configured" | "bundled" | "system" | "none";
  /**
   * The hsd bundle this version of Namehold downloads for this system, as
   * its code pins it (R4); `null` on a system without a bundle. Optional:
   * older backends never send it.
   */
  bundle?: { id: string; url: string; size: number; sha256: string } | null;
  /**
   * The bundle installed in Namehold's folder that this version runs (R11,
   * R14): its id, and whether it is the one `bundle` names (`false` for an
   * earlier one still accepted, which Settings offers to update). `null` when
   * none is installed. Optional: older backends never send it.
   */
  installed_bundle?: { id: string; current: boolean } | null;
  /**
   * Whether Namehold can start and manage a node on this system (it cannot on
   * Windows yet). Optional: older backends never send it.
   */
  own_node_supported?: boolean;
  version: string | null;
  data_dir: string;
  /** The active wallet's network as hsd names it (`main`, `testnet`, …); `null` with no active wallet. */
  network: string | null;
  /** The child process we spawned is still alive (not proof the RPC is up). */
  process_alive: boolean;
  /** Whose node this is (spec 2026-10-24 R7): `own` (started by Namehold, this session or an earlier one), `outside` (answers, but Namehold did not start it, so Stop is disabled), `none`. */
  ownership: "own" | "outside" | "none";
  /** An own node whose RPC has not answered yet (R11). */
  starting: boolean;
  /**
   * An own node whose process lives on long after its start (10 minutes)
   * without answering: stuck, not starting. Stop it, then Start. Optional:
   * older backends never send it.
   */
  not_answering?: boolean;
  /**
   * An own node that answered before and does not right now, within the
   * grace: running and busy, neither starting nor stuck. Light mode's node
   * is, for a minute or two, when it starts rereading the chain for a new
   * wallet. Optional: older backends never send it.
   */
  busy?: boolean;
  /** The node's RPC actually answered — the truthful "node is up" signal. */
  connected: boolean;
  /** Chain height from the RPC probe, when connected. */
  height: number | null;
  /** Sync progress 0.0..=1.0, when the node reports it. */
  verification_progress: number | null;
  /**
   * `getblockchaininfo.headers`. hsd does not sync headers first, so this is
   * its own chain height, not the network's: never show it as a total.
   */
  headers: number | null;
  /**
   * The highest height the node's peers report (`getpeerinfo`), read only
   * while the node syncs: the total to show next to `height`. Optional: older
   * backends never send it, and a node with no peers has none.
   */
  network_height?: number | null;
  /**
   * Whether the node has reached the chain tip, as the backend's own
   * `chain_synced` rule decides it — the same verdict the read and write gates
   * act on. Read this rather than comparing height/headers/progress here, or
   * the label and what reads actually do can disagree.
   */
  synced: boolean;
  /** Why the last start failed (with log tail), when the RPC isn't answering. */
  last_error: string | null;
  /** The failure is a chain/index mismatch hsd can't fix in place → offer re-sync. */
  index_mismatch: boolean;
  /** Current read source: "local" (node synced) or "explorer" (fallback). */
  read_source: "local" | "explorer";
  /** Node operating mode: "full" or "spv". */
  node_mode: NodeMode;
}

/** Poll the hsd node status (binary, data dir, connected, height). */
export function useNodeStatus() {
  return useQuery<NodeStatus>({
    queryKey: ["node-status"],
    queryFn: () => invoke<NodeStatus>("node_status"),
    refetchInterval: 3000,
    retry: false,
  });
}

/**
 * `true` when the local node is connected AND fully synced — i.e. it is the
 * authoritative read source right now. Derived from `node_status.read_source`
 * ("local" only when the backend's sync gate passes). Freshness policies gate
 * their `refetchInterval`/auto-sync on this: when it's `false`, the node can't
 * give a fresher answer than the cache/explorer, so we don't poll or sync.
 */
export function useNodeLive(): boolean {
  return useNodeStatus().data?.read_source === "local";
}

// Start/stop affect node connectivity, which also gates sending — invalidate the
// node status AND the wallet queries (writeCapability/signer/balances) so every
// status surface updates together.
function invalidateNode(qc: ReturnType<typeof useQueryClient>) {
  qc.invalidateQueries({ queryKey: ["node-status"] });
  qc.invalidateQueries({ queryKey: ["wallet"] });
}

/** Start hsd against the configured data directory. */
export function useStartHsd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => invoke<NodeStatus & { message?: string }>("start_hsd"),
    onSuccess: () => invalidateNode(qc),
  });
}

/** Stop the app-managed hsd node. */
export function useStopHsd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => invoke("stop_hsd"),
    onSuccess: () => invalidateNode(qc),
  });
}

/**
 * One-click recovery when the existing chain's indexes don't match what the
 * wallet needs (hsd can't change them in place): moves the old chain to a
 * timestamped backup and re-syncs with the required indexes.
 */
export function useResyncHsd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => invoke("resync_hsd_chain"),
    onSuccess: () => invalidateNode(qc),
  });
}
