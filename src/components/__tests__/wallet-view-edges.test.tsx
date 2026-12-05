import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, useLocation } from "react-router-dom";
import type { ReactNode } from "react";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));
vi.mock("../../lib/clipboard", () => ({
  writeText: vi.fn().mockResolvedValue(undefined),
  readText: vi.fn().mockResolvedValue(""),
}));

import { WalletView } from "../WalletView";
import { useUiStore } from "../../stores/ui";
import { useSyncTriggerStore } from "../../stores/syncTrigger";
import { dispatchAction } from "../../lib/actionBus";
import type { SyncStatus } from "../../queries/sync";

// The Wallet page's less travelled paths: the sync controls and their
// failures, the keyboard actions, the balance extras, the review screen of a
// draft without a summary, and the links that leave the page.

const baseProfile = {
  id: "p1",
  label: "Primary",
  kind: "mnemonic_hot",
  network: "regtest",
  accountXpub: "xpubFAKE000000000000",
  accountIndex: 0,
  receiveDepth: 20,
  changeDepth: 20,
  receiveAddress: "rs1qexamplereceiveaddr",
  lastSyncedHeight: 10,
  lastSyncedAt: null as string | null,
  lastExplorerSyncAt: null as string | null,
  watchOnly: false,
  hasPassphrase: true,
  active: true,
};

const ADDRESS = "rs1qpmy37srkkwr9psxgka4vyqkcuyqzmcx4v3r44t";

type Overrides = {
  profile?: Partial<typeof baseProfile>;
  unlocked?: boolean;
  canWrite?: boolean;
  spendableDoos?: number;
  confirmedDoos?: number;
  nameControlDoos?: number;
  immatureDoos?: number;
  immatureInBlocks?: number | null;
  names?: unknown[];
  history?: unknown[];
  sync?: () => SyncStatus | null;
  /** Answers for single commands, checked before the defaults. */
  extra?: Record<string, () => Promise<unknown>>;
};

function syncStatus(overrides: Partial<SyncStatus> = {}): SyncStatus {
  return {
    running: false,
    step: "idle",
    progressLabel: "",
    repaired: 0,
    repairCandidates: 0,
    repairRemaining: 0,
    discovered: 0,
    namesSynced: 0,
    errors: [],
    startedAt: null,
    finishedAt: null,
    discoverAddressesTotal: 0,
    discoverAddressesDone: 0,
    discoverTxsScanned: 0,
    discoverCandidates: 0,
    discoverCurrentName: "",
    waiting: false,
    cancelRequested: false,
    ...overrides,
  };
}

function routeInvoke(o: Overrides = {}) {
  const profile = { ...baseProfile, ...(o.profile ?? {}) };
  const unlocked = o.unlocked ?? false;
  const canWrite = o.canWrite ?? false;
  return (cmd: string) => {
    const extra = o.extra?.[cmd];
    if (extra) return extra();
    switch (cmd) {
      case "list_wallet_profiles":
        return Promise.resolve([profile]);
      case "get_signer_session":
        return Promise.resolve({
          walletProfileId: unlocked ? profile.id : null,
          unlocked,
          unlockedUntilEpochMs: unlocked ? Date.now() + 60000 : 0,
        });
      case "get_write_capability":
        return Promise.resolve({
          signerUnlocked: unlocked,
          broadcasterAvailable: true,
          canWrite,
          reason: canWrite ? null : "Unlock your wallet to sign transactions.",
        });
      case "get_wallet_balances":
        return Promise.resolve({
          liquidDoos: o.spendableDoos ?? 5_000_000,
          nameControlDoos: o.nameControlDoos ?? 0,
          nameLockupDoos: 0,
          immatureDoos: o.immatureDoos ?? 0,
          immatureInBlocks: o.immatureInBlocks ?? null,
          totalDoos: o.spendableDoos ?? 5_000_000,
        });
      case "read_balance":
        return Promise.resolve({
          confirmed: o.confirmedDoos ?? 0,
          unconfirmed: 0,
          locked_confirmed: 0,
          locked_unconfirmed: 0,
        });
      case "get_sync_status":
        return Promise.resolve(o.sync ? o.sync() : null);
      case "read_names":
        return Promise.resolve(o.names ?? []);
      case "read_action_history":
        return Promise.resolve(o.history ?? []);
      case "list_tx_drafts":
      case "list_watchlist":
        return Promise.resolve([]);
      default:
        return Promise.resolve(null);
    }
  };
}

let location = "";
function LocationProbe() {
  const loc = useLocation();
  location = `${loc.pathname}${loc.search}`;
  return null;
}

function wrapper(at = "/wallet") {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={[at]}>
          {children}
          <LocationProbe />
        </MemoryRouter>
      </QueryClientProvider>
    );
  };
}

const toasts = () => useUiStore.getState().toastQueue.map((t) => t.message);
const called = (cmd: string) => invokeMock.mock.calls.some((c) => c[0] === cmd);

beforeEach(() => {
  invokeMock.mockReset();
  location = "";
  useUiStore.setState({ toastQueue: [] });
  useSyncTriggerStore.setState({ manualSync: false });
  Element.prototype.scrollIntoView = vi.fn();
});

describe("WalletView — Sync button", () => {
  it("starts a background sync and says so", async () => {
    invokeMock.mockImplementation(routeInvoke({ canWrite: true, unlocked: true }));
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByRole("button", { name: /^Sync$/ }));

    await waitFor(() => expect(toasts()).toContain("Sync started in background"));
    expect(called("start_full_sync")).toBe(true);
    expect(useSyncTriggerStore.getState().manualSync).toBe(true);
  });

  it("drops the manual flag and shows the error when the sync cannot start", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        extra: { start_full_sync: () => Promise.reject(new Error("sync already running")) },
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByRole("button", { name: /^Sync$/ }));

    await waitFor(() => expect(toasts().some((m) => /sync already running/.test(m))).toBe(true));
    expect(useSyncTriggerStore.getState().manualSync).toBe(false);
  });

  it("clears the manual flag once a running sync finishes", async () => {
    let running = true;
    invokeMock.mockImplementation(
      routeInvoke({ sync: () => syncStatus({ running, step: "node", progressLabel: "Syncing" }) }),
    );
    useSyncTriggerStore.setState({ manualSync: true });
    render(<WalletView />, { wrapper: wrapper() });

    const stop = await screen.findByRole("button", { name: /^Stop$/ });
    running = false;
    // Stop invalidates the status: the next read sees the run finished.
    fireEvent.click(stop);

    await waitFor(() => expect(useSyncTriggerStore.getState().manualSync).toBe(false));
    expect(await screen.findByRole("button", { name: /^Sync$/ })).toBeInTheDocument();
  });

  it("shows Stopping… and a disabled Stop once a cancel was requested", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        sync: () => syncStatus({ running: true, step: "node", cancelRequested: true }),
      }),
    );
    useSyncTriggerStore.setState({ manualSync: true });
    render(<WalletView />, { wrapper: wrapper() });

    expect(await screen.findByRole("button", { name: /Stopping…/ })).toBeDisabled();
  });

  it("toasts the error when Stop fails", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        sync: () => syncStatus({ running: true, step: "node" }),
        extra: { cancel_full_sync: () => Promise.reject(new Error("no run to cancel")) },
      }),
    );
    useSyncTriggerStore.setState({ manualSync: true });
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByRole("button", { name: /^Stop$/ }));

    await waitFor(() => expect(toasts().some((m) => /no run to cancel/.test(m))).toBe(true));
  });

  it("shows every discovery counter while a manual sync discovers names", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        sync: () =>
          syncStatus({
            running: true,
            step: "discover",
            progressLabel: "Discovering names…",
            waiting: true,
            discoverAddressesTotal: 40,
            discoverAddressesDone: 12,
            discoverTxsScanned: 7,
            discoverCandidates: 3,
            discoverCurrentName: "alpha",
            discovered: 2,
            errors: ["explorer timeout", "bad reply"],
          }),
      }),
    );
    useSyncTriggerStore.setState({ manualSync: true });
    render(<WalletView />, { wrapper: wrapper() });

    const panel = await screen.findByTestId("sync-status");
    const text = panel.textContent ?? "";
    expect(text).toMatch(/Step: discover \(waiting for explorer…\)/);
    expect(text).toMatch(/Addresses: 12 \/ 40/);
    expect(text).toMatch(/Transactions scanned: 7/);
    expect(text).toMatch(/Candidate names found: 3/);
    expect(text).toMatch(/Checking: alpha/);
    expect(text).toMatch(/Newly discovered: 2/);
    expect(text).toMatch(/Errors: explorer timeout; bad reply/);
  });

  it("hides the discovery-only counters outside the discover step", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        sync: () =>
          syncStatus({
            running: true,
            step: "repair",
            progressLabel: "Repairing…",
            discoverAddressesTotal: 40,
            discoverTxsScanned: 7,
          }),
      }),
    );
    useSyncTriggerStore.setState({ manualSync: true });
    render(<WalletView />, { wrapper: wrapper() });

    const panel = await screen.findByTestId("sync-status");
    expect(panel.textContent).not.toMatch(/Addresses:/);
    expect(panel.textContent).not.toMatch(/Transactions scanned/);
    expect(panel.textContent).not.toMatch(/Errors:/);
  });
});

describe("WalletView — keyboard actions", () => {
  it("wallet:sync starts a sync like the button", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    act(() => dispatchAction("wallet:sync"));

    await waitFor(() => expect(called("start_full_sync")).toBe(true));
  });

  it("wallet:send with no way to send toasts the reason instead of doing nothing", async () => {
    invokeMock.mockImplementation(routeInvoke({ canWrite: false }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByText("Unlock your wallet to sign transactions.");

    act(() => dispatchAction("wallet:send"));

    expect(toasts()).toContain("Unlock your wallet to sign transactions.");
    expect(screen.queryByText("Send HNS")).toBeNull();
  });

  it("wallet:send opens the form when the wallet can send", async () => {
    invokeMock.mockImplementation(routeInvoke({ canWrite: true, unlocked: true }));
    render(<WalletView />, { wrapper: wrapper() });
    await waitFor(() => expect(screen.getByTestId("wallet-send")).toBeEnabled());

    act(() => dispatchAction("wallet:send"));

    expect(await screen.findByText("Send HNS")).toBeInTheDocument();
  });

  it("wallet:toggleLock locks an unlocked hot wallet", async () => {
    invokeMock.mockImplementation(routeInvoke({ canWrite: true, unlocked: true }));
    render(<WalletView />, { wrapper: wrapper() });
    await waitFor(() => expect(screen.getByTestId("wallet-send")).toBeEnabled());

    act(() => dispatchAction("wallet:toggleLock"));

    await waitFor(() => expect(called("lock_local_signer")).toBe(true));
  });

  it("wallet:toggleLock does nothing for a Ledger wallet", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { kind: "ledger_hardware" }, canWrite: true }),
    );
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    act(() => dispatchAction("wallet:toggleLock"));

    expect(called("lock_local_signer")).toBe(false);
    expect(called("unlock_local_signer")).toBe(false);
  });

  it("wallet:openReceive opens the receive dialog, and its close hides it", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    act(() => dispatchAction("wallet:openReceive"));
    expect(await screen.findByText("Receive HNS")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByText("Receive HNS")).toBeNull());
  });
});

describe("WalletView — balance extras", () => {
  it("shows name value and a single immature block", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ nameControlDoos: 2_000_000, immatureDoos: 1_000_000, immatureInBlocks: 1 }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    expect((await screen.findByTestId("balance-name-value")).textContent).toMatch(/Name value\s*2/);
    expect(screen.getByTestId("balance-immature").textContent).toMatch(/\(1 block\)/);
  });

  it("leaves the block count off when immature coins have none", async () => {
    invokeMock.mockImplementation(routeInvoke({ immatureDoos: 1_000_000, immatureInBlocks: 0 }));
    render(<WalletView />, { wrapper: wrapper() });

    expect((await screen.findByTestId("balance-immature")).textContent).not.toMatch(/block/);
  });
});

describe("WalletView — Start node from the needs-node-sync callout", () => {
  const needsSync = { spendableDoos: 0, confirmedDoos: 9_000_000 };

  it("keeps the callout when the node starts but the sync does not", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        ...needsSync,
        extra: { start_full_sync: () => Promise.reject(new Error("sync refused")) },
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByTestId("needs-node-sync-start"));

    await waitFor(() => expect(toasts().some((m) => /sync refused/.test(m))).toBe(true));
    expect(called("start_hsd")).toBe(true);
    expect(useSyncTriggerStore.getState().manualSync).toBe(false);
    expect(screen.queryByTestId("needs-node-sync-settings")).toBeNull();
  });

  it("says Starting… while the node starts", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ ...needsSync, extra: { start_hsd: () => new Promise(() => {}) } }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByTestId("needs-node-sync-start"));

    expect(await screen.findByRole("button", { name: "Starting…" })).toBeDisabled();
  });

  it("Open Settings goes to the node section after a failed start", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        ...needsSync,
        extra: { start_hsd: () => Promise.reject(new Error("binary not found")) },
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByTestId("needs-node-sync-start"));
    fireEvent.click(await screen.findByTestId("needs-node-sync-settings"));

    await waitFor(() => expect(location).toMatch(/^\/settings/));
    expect(location).toMatch(/node/);
  });
});

describe("WalletView — links off the page", () => {
  it("All names opens Names filtered to what needs you", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByTestId("needs-you-all-names"));

    await waitFor(() => expect(location).toBe("/names?filter=needs"));
  });

  it("a name in Recent activity opens its page", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        history: [
          {
            txid: "bb",
            action: "bid",
            name: "foo",
            nameHash: "deadbeef",
            valueDoos: 0,
            direction: "send",
            height: 200,
            time: Math.floor(Date.now() / 1000),
            confirmed: true,
            counterparty: null,
          },
        ],
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByRole("button", { name: /foo/ }));

    await waitFor(() => expect(location).toMatch(/foo/));
  });

  it("Finalize in Needs you sends the purchase's finalize", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        canWrite: true,
        unlocked: true,
        names: [
          {
            name: "dexreviews",
            state: null,
            height: null,
            renewal: null,
            owner: null,
            owner_address: "rs1qdest",
            registered: true,
            expired: null,
            stats: null,
            shakedex: {
              state: "awaitingFinalize",
              blocksRemaining: 0,
              purchaseId: "p9",
              purchaseDraftId: "draft-p9",
              priceDoos: 5_000_000,
              lockupBlocks: 10,
              wallClockTiming: false,
            },
          },
        ],
        extra: {
          shakedex_build_purchase_finalize_draft: () =>
            Promise.resolve({
              id: "fd9",
              walletProfileId: "p1",
              action: "shakedex_purchase_finalize",
              status: "draft",
              summary: {
                action: "shakedex_purchase_finalize",
                name: "dexreviews",
                purchaseId: "p9",
                sendTotalDoos: 0,
                feeDoos: 1000,
                totalDoos: 1000,
                changeDoos: 0,
                inputTotalDoos: 1000,
                numInputs: 1,
                recipientAddress: "rs1qdest",
                destinationAddress: "rs1qdest",
                txid: null,
                warnings: [],
              },
              errorMessage: null,
              txid: null,
              confirmationHeight: null,
              createdAt: "2026-01-01",
              purchaseLostReason: null,
            }),
          sign_tx_draft: () => Promise.resolve({}),
          broadcast_tx_draft: () =>
            Promise.resolve({ draftId: "fd9", txid: "ab".repeat(32), status: "broadcast" }),
        },
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    fireEvent.click(await screen.findByRole("button", { name: "Finalize" }));

    await waitFor(() =>
      expect(toasts()).toContain(
        ".dexreviews finalize sent · it moves into your wallet once mined",
      ),
    );
    const call = invokeMock.mock.calls.find(
      (c) => c[0] === "shakedex_build_purchase_finalize_draft",
    );
    expect(call?.[1]).toMatchObject({ purchaseId: "p9" });
  });
});

describe("WalletView — send form failures", () => {
  async function openForm(o: Overrides) {
    invokeMock.mockImplementation(routeInvoke({ canWrite: true, unlocked: true, ...o }));
    render(<WalletView />, { wrapper: wrapper() });
    await waitFor(() => expect(screen.getByTestId("wallet-send")).toBeEnabled());
    fireEvent.click(screen.getByTestId("wallet-send"));
    fireEvent.change(screen.getByLabelText("Destination Address"), {
      target: { value: ADDRESS },
    });
  }

  it("toasts the error when Max cannot estimate", async () => {
    await openForm({
      extra: { estimate_tx_draft_fee: () => Promise.reject(new Error("no coins to sweep")) },
    });

    fireEvent.click(screen.getByRole("button", { name: /^Max$/ }));

    await waitFor(() => expect(toasts().some((m) => /no coins to sweep/.test(m))).toBe(true));
    expect(screen.getByLabelText("Amount (HNS)")).toHaveValue("");
  });

  it("stays on the form and shows the error inline when Review cannot build", async () => {
    await openForm({
      extra: { build_send_hns_draft: () => Promise.reject(new Error("fee too high")) },
    });
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "1" } });

    fireEvent.click(screen.getByRole("button", { name: "Review" }));

    expect(await screen.findByTestId("send-build-error")).toHaveTextContent("fee too high");
    expect(screen.getByRole("button", { name: "Review" })).toBeInTheDocument();
  });

  it("reviews a draft without a summary as zeros and asks to unlock when locked", async () => {
    await openForm({
      unlocked: false,
      extra: {
        build_send_hns_draft: () =>
          Promise.resolve({
            id: "d1",
            walletProfileId: "p1",
            action: "send_hns",
            status: "draft",
            summary: null,
            errorMessage: null,
            txid: null,
            createdAt: "2026-01-01",
          }),
      },
    });
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "Review" }));

    expect(await screen.findByRole("button", { name: "Sign & Broadcast" })).toBeInTheDocument();
    expect(screen.getByTestId("send-recipient")).toBeEmptyDOMElement();
    // Amount, fee and change all fall back to zero.
    const zeroHns = screen.getAllByText(
      (_, el) => el?.tagName === "SPAN" && /^0(\.0+)? HNS$/.test(el.textContent ?? ""),
    );
    expect(zeroHns).toHaveLength(3);
    expect(
      screen.getByText("You'll be asked for your passphrase in a secure window to sign."),
    ).toBeInTheDocument();
  });

  it("asks to confirm on the Ledger while a Ledger send is signing", async () => {
    await openForm({
      profile: { kind: "ledger_hardware" },
      unlocked: false,
      extra: {
        build_send_hns_draft: () =>
          Promise.resolve({
            id: "d1",
            walletProfileId: "p1",
            action: "send_hns",
            status: "draft",
            summary: {
              action: "send_hns",
              sendTotalDoos: 1_000_000,
              feeDoos: 1410,
              changeDoos: 0,
              inputTotalDoos: 1_001_410,
              numInputs: 1,
              recipientAddress: ADDRESS,
              txid: null,
              warnings: [],
            },
            errorMessage: null,
            txid: null,
            createdAt: "2026-01-01",
          }),
        sign_tx_draft: () => new Promise(() => {}),
        sign_tx_draft_ledger: () => new Promise(() => {}),
      },
    });
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "Review" }));

    // A Ledger counts as unlocked: no passphrase prompt.
    const send = await screen.findByRole("button", { name: "Sign & Broadcast" });
    expect(screen.queryByText(/asked for your passphrase/)).toBeNull();
    fireEvent.click(send);

    expect(await screen.findByRole("button", { name: "Confirm on your Ledger…" })).toBeDisabled();
  });
});
