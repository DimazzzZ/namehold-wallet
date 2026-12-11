import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, within, act } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import type { ReactNode } from "react";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("../../lib/openExternal", async (orig) => ({
  ...(await orig<typeof import("../../lib/openExternal")>()),
  openExternal: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));
// The app copies via ../../lib/clipboard (which falls back to
// navigator.clipboard under jsdom); mock it so we can assert the exact text.
const clipboardWriteMock = vi.fn().mockResolvedValue(undefined);
vi.mock("../../lib/clipboard", () => ({
  writeText: (...args: unknown[]) => clipboardWriteMock(...args),
  readText: vi.fn().mockResolvedValue(""),
}));

import { WalletView } from "../WalletView";
import { NamesView } from "../NamesView";
import { NameRoute } from "../NamePage";
import { LocationProbe } from "../../test/namePage";
import { WalletSwitcher } from "../shell/WalletSwitcher";
import { ReadinessPill } from "../shell/ReadinessPill";
import { WalletManager } from "../WalletManager";
import { useUiStore } from "../../stores/ui";

/**
 * The Wallet page with the shell parts that took over its wallet controls
 * (shell-v2): the switcher + lock, the readiness popover, the one Wallets dialog.
 */
function WithShell() {
  const dialog = useUiStore((s) => s.walletsDialog);
  const close = useUiStore((s) => s.closeWallets);
  return (
    <>
      <WalletSwitcher />
      <ReadinessPill />
      <WalletView />
      <WalletManager open={dialog !== null} startInAddMode={dialog === "add"} onClose={close} />
    </>
  );
}

const openReadiness = async () => fireEvent.click(await screen.findByTestId("readiness-pill"));
import { openExternal } from "../../lib/openExternal";
import type { SyncStatus } from "../../queries/sync";
import { useSyncTriggerStore } from "../../stores/syncTrigger";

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

type Overrides = {
  profile?: Partial<typeof baseProfile>;
  profiles?: unknown[];
  unlocked?: boolean;
  /** Profile the unlocked signer belongs to; defaults to the active one. */
  signerProfileId?: string;
  canWrite?: boolean;
  draft?: unknown;
  spendableDoos?: number;
  immatureDoos?: number;
  immatureInBlocks?: number | null;
  confirmedDoos?: number;
  renewals?: unknown;
  drafts?: unknown[];
  names?: unknown[];
  history?: unknown[];
};

function routeInvoke(o: Overrides = {}) {
  const profile = { ...baseProfile, ...(o.profile ?? {}) };
  const unlocked = o.unlocked ?? false;
  const canWrite = o.canWrite ?? false;
  return (cmd: string) => {
    switch (cmd) {
      case "list_wallet_profiles":
        return Promise.resolve(o.profiles ?? [profile]);
      case "get_signer_session":
        return Promise.resolve({
          walletProfileId: unlocked ? (o.signerProfileId ?? profile.id) : null,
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
          nameControlDoos: 0,
          nameLockupDoos: 0,
          immatureDoos: o.immatureDoos ?? 0,
          immatureInBlocks: o.immatureInBlocks ?? null,
          totalDoos: (o.spendableDoos ?? 5_000_000) + (o.immatureDoos ?? 0),
        });
      case "read_balance":
        return Promise.resolve({
          confirmed: o.confirmedDoos ?? 0,
          unconfirmed: 0,
          locked_confirmed: 0,
          locked_unconfirmed: 0,
        });
      case "list_tx_drafts":
        return Promise.resolve(o.drafts ?? []);
      case "read_action_history":
        return Promise.resolve(o.history ?? []);
      case "refresh_tx_confirmations":
        return Promise.resolve(null);
      case "read_renewals":
        return Promise.resolve(
          o.renewals ?? {
            walletProfileId: profile.id,
            currentHeight: null,
            heightSource: "unknown",
            expiringSoonThresholdDays: 30,
            names: [],
          },
        );
      case "read_names":
        return Promise.resolve(
          o.names ?? [
            {
              name: "example",
              state: "CLOSED",
              height: 100,
              renewal: 200,
              owner: { hash: "tx1", index: 0 },
              stats: null,
            },
          ],
        );
      case "list_watchlist":
        return Promise.resolve([]);
      case "build_send_hns_draft":
        return Promise.resolve(
          o.draft ?? {
            id: "d1",
            walletProfileId: profile.id,
            action: "send_hns",
            status: "draft",
            summary: {
              action: "send_hns",
              sendTotalDoos: 1_000_000,
              feeDoos: 1410,
              changeDoos: 3_998_590,
              inputTotalDoos: 5_000_000,
              numInputs: 1,
              recipientAddress: "rs1qpmy37srkkwr9psxgka4vyqkcuyqzmcx4v3r44t",
              txid: null,
              warnings: [],
            },
            errorMessage: null,
            txid: null,
            createdAt: "2026-01-01",
          },
        );
      default:
        return Promise.resolve(null);
    }
  };
}

function wrapper(at = "/wallet") {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={[at]}>{children}</MemoryRouter>
      </QueryClientProvider>
    );
  };
}

beforeEach(() => {
  useUiStore.setState({ walletsDialog: null, walletMenuOpen: false, readinessOpen: false });
  invokeMock.mockReset();
  clipboardWriteMock.mockClear();
  // Reset the sync trigger store to default state before each test.
  useSyncTriggerStore.setState({ manualSync: false });
  // Mock scrollIntoView (jsdom doesn't implement it)
  Element.prototype.scrollIntoView = vi.fn();
});

describe("WalletView (non-custodial)", () => {
  it("shows the signer locked when the unlocked session belongs to another profile", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, signerProfileId: "other", canWrite: true }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.getByText(/Signer locked/i)).toBeInTheDocument();
    expect(screen.queryByText(/Signer unlocked/i)).not.toBeInTheDocument();
  });

  it("shows a locked signer and an Unlock control, with NO secret inputs in the DOM", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false, canWrite: false }));
    const { container } = render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.getByText(/Signer locked/i)).toBeInTheDocument();
    // Multiple Unlock buttons may render (account-bar + inline notices);
    // any of them is sufficient to satisfy "an Unlock control exists".
    expect(screen.getAllByRole("button", { name: /Unlock/i }).length).toBeGreaterThan(0);

    // The core guarantee: React never renders a password/secret input field.
    expect(container.querySelector('input[type="password"]')).toBeNull();
    // And no mnemonic entry surface exists.
    expect(container.querySelector("textarea")).toBeNull();
  });

  it("the Unlock button delegates to the secure unlock command", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // Click the first Unlock button (the account-bar one); the inline notice
    // Unlock buttons delegate to the same command.
    fireEvent.click(screen.getAllByRole("button", { name: /Unlock/i })[0]!);

    // Unlocking must go through the secure command (which prompts in the Rust
    // secure window) — never a React-side passphrase path.
    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "unlock_local_signer");
      expect(call?.[1]).toEqual({ walletProfileId: "p1" });
    });
  });

  it("a no-passphrase wallet shows one-click unlock copy (no passphrase prompt mention)", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { hasPassphrase: false }, unlocked: false }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.getByText(/Signer locked/i)).toBeInTheDocument();
    expect(screen.getByText("No passphrase set — just click Unlock")).toBeInTheDocument();
    expect(screen.queryByText(/Unlock with your passphrase/i)).toBeNull();
    expect(screen.getAllByRole("button", { name: /Unlock/i }).length).toBeGreaterThan(0);
  });

  describe("a mainnet wallet without a passphrase", () => {
    const renderWith = async (profile: Partial<typeof baseProfile>) => {
      invokeMock.mockImplementation(routeInvoke({ profile }));
      render(<WalletView />, { wrapper: wrapper() });
      await screen.findByTestId("receive-open");
    };
    const mainnet = { network: "mainnet", receiveAddress: "hs1qexample", hasPassphrase: false };

    it("warns and links to the steps in the manual", async () => {
      await renderWith(mainnet);
      const note = screen.getByTestId("no-passphrase-warning");
      expect(note).toHaveTextContent("This wallet has no passphrase.");
      fireEvent.click(within(note).getByRole("button", { name: "How to move it…" }));
      expect(openExternal).toHaveBeenCalledWith(
        "https://github.com/DimazzzZ/namehold-wallet/blob/main/docs/USER_MANUAL.md#a-mainnet-wallet-without-a-passphrase",
      );
    });

    it.each([
      ["has a passphrase", { ...mainnet, hasPassphrase: true }],
      ["is on a test network", { ...mainnet, network: "regtest" }],
      ["is a Ledger", { ...mainnet, kind: "ledger_hardware" }],
      ["is watch-only", { ...mainnet, watchOnly: true }],
    ])("says nothing when the wallet %s", async (_case, profile) => {
      await renderWith(profile);
      expect(screen.queryByTestId("no-passphrase-warning")).toBeNull();
    });
  });

  it("a passphrase wallet still shows the secure-window unlock copy", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { hasPassphrase: true }, unlocked: false }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.getByText("Unlock with your passphrase, in a secure window")).toBeInTheDocument();
  });

  it("send dialog collects only address + amount (no passphrase field)", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
    const { container } = render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-send"));

    expect(screen.getByText(/Destination Address/i)).toBeInTheDocument();
    expect(screen.getByText(/Amount \(HNS\)/i)).toBeInTheDocument();
    // No passphrase/secret input anywhere in the send flow.
    expect(container.querySelector('input[type="password"]')).toBeNull();
  });

  it("building a draft shows a fee/change preview before broadcast", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-send"));
    fireEvent.change(screen.getByPlaceholderText(/rs1q/i), {
      target: { value: "rs1qpmy37srkkwr9psxgka4vyqkcuyqzmcx4v3r44t" },
    });
    fireEvent.change(screen.getByPlaceholderText("1.0"), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: /Review/i }));

    await waitFor(() => expect(screen.getByText(/Sign & Broadcast/i)).toBeInTheDocument());
    expect(screen.getByText(/Fee/i)).toBeInTheDocument();
    expect(screen.getByText(/Change/i)).toBeInTheDocument();
  });

  it("shows a 'connect & sync a node' hint when explorer balance > 0 but spendable is 0", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, spendableDoos: 0, confirmedDoos: 1_400_000 }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    expect(await screen.findByTestId("needs-node-sync")).toBeInTheDocument();
    // Can't send with nothing synced, even though the signer/node are ready.
    expect(screen.getByTestId("wallet-send")).toBeDisabled();
  });

  it("shows freshly mined coins as Immature and refuses to spend them", async () => {
    // A just-mined wallet: the node reported the coinbase, but it cannot be
    // spent for another 40 blocks. Before this split the same value showed up
    // as "spendable", Send was enabled, and the build failed at the backend.
    invokeMock.mockImplementation(
      routeInvoke({
        unlocked: true,
        canWrite: true,
        spendableDoos: 0,
        immatureDoos: 2_000_000_000,
        immatureInBlocks: 40,
        confirmedDoos: 0,
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    const cell = await screen.findByTestId("balance-immature");
    expect(cell).toHaveTextContent(/Immature/i);
    expect(cell).toHaveTextContent(/40 blocks/i);
    // Nothing spendable, so the send flow stays shut even though the signer is
    // unlocked and the node can write.
    expect(screen.getByTestId("wallet-send")).toBeDisabled();
  });

  it("hides the Immature cell when every coin has matured", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, spendableDoos: 2_000_000_000 }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    expect(screen.queryByTestId("balance-immature")).toBeNull();
    expect(screen.getByTestId("wallet-send")).not.toBeDisabled();
  });

  it("needs-node-sync callout has a Start node button that calls start_hsd", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, spendableDoos: 0, confirmedDoos: 1_400_000 }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    const btn = await screen.findByTestId("needs-node-sync-start");
    expect(btn).toBeInTheDocument();
    expect(btn).toHaveTextContent(/Start node/i);

    fireEvent.click(btn);
    await waitFor(() => {
      expect(invokeMock.mock.calls.map((c) => c[0])).toContain("start_hsd");
    });
  });

  // The callout says what the node is doing: only a node that is not there
  // is offered to be started. Seen 2026-12-08: "Start your node" with a Start
  // button for the 48 minutes a light-mode node, running, reread the chain.
  describe("needs-node-sync callout by what the node is doing", () => {
    const withNode = (node: Record<string, unknown>) =>
      invokeMock.mockImplementation((cmd: string) =>
        cmd === "node_status"
          ? Promise.resolve(node)
          : routeInvoke({
              unlocked: true,
              canWrite: true,
              spendableDoos: 0,
              confirmedDoos: 1_400_000,
            })(cmd),
      );
    const text = () => screen.findByTestId("needs-node-sync-text");

    it("a light-mode node reading the chain: says so with its progress, no Start", async () => {
      withNode({
        connected: true,
        synced: false,
        node_mode: "spv",
        verification_progress: 0.0979,
        process_alive: true,
        ownership: "own",
      });
      render(<WalletView />, { wrapper: wrapper() });
      await waitFor(async () =>
        expect(await text()).toHaveTextContent(
          "Light mode: your SPV node is reading the chain (9.7%)",
        ),
      );
      expect(await text()).toHaveTextContent("about half an hour");
      expect(screen.queryByTestId("needs-node-sync-start")).toBeNull();
      expect(screen.queryByTestId("needs-node-sync-sync")).toBeNull();
    });

    it("a full node still syncing: says so, no Start", async () => {
      withNode({ connected: true, synced: false, node_mode: "full", verification_progress: 0.5 });
      render(<WalletView />, { wrapper: wrapper() });
      await waitFor(async () =>
        expect(await text()).toHaveTextContent("Your node is still syncing (50%)"),
      );
      expect(await text()).not.toHaveTextContent("Light mode");
      expect(screen.queryByTestId("needs-node-sync-start")).toBeNull();
    });

    it("a running node that does not answer (starting or busy): says so, no Start", async () => {
      for (const node of [
        { connected: false, starting: true, ownership: "own" },
        { connected: false, starting: false, busy: true, ownership: "own" },
      ]) {
        withNode(node);
        const view = render(<WalletView />, { wrapper: wrapper() });
        await waitFor(async () =>
          expect(await text()).toHaveTextContent("running but does not answer yet"),
        );
        expect(screen.queryByTestId("needs-node-sync-start")).toBeNull();
        view.unmount();
      }
    });

    it("a synced node whose coins are not read yet: offers Sync, which starts a sync", async () => {
      withNode({ connected: true, synced: true, node_mode: "spv", verification_progress: 1 });
      render(<WalletView />, { wrapper: wrapper() });
      await waitFor(async () => expect(await text()).toHaveTextContent("Your node is synced"));
      expect(screen.queryByTestId("needs-node-sync-start")).toBeNull();
      fireEvent.click(screen.getByTestId("needs-node-sync-sync"));
      await waitFor(() =>
        expect(invokeMock.mock.calls.map((c) => c[0])).toContain("start_full_sync"),
      );
      expect(invokeMock.mock.calls.map((c) => c[0])).not.toContain("start_hsd");
    });

    it("no hsd on this computer: the three ways to a node in place of Start", async () => {
      withNode({
        connected: false,
        starting: false,
        process_alive: false,
        ownership: "none",
        binary_found: false,
        bundle: { id: "8.0.0-1", url: "https://x", size: 56_111_229, sha256: "7e".repeat(32) },
      });
      render(<WalletView />, { wrapper: wrapper() });
      await waitFor(async () =>
        expect(await text()).toHaveTextContent("this computer has no hsd to run one"),
      );
      expect(await screen.findByTestId("needs-node-setup-choice")).toBeInTheDocument();
      expect(screen.getByTestId("node-setup-mode-spv")).toBeChecked();
      expect(screen.queryByTestId("needs-node-sync-start")).toBeNull();
    });

    it("no node at all: the Start node offer stays", async () => {
      withNode({ connected: false, starting: false, process_alive: false, ownership: "none" });
      render(<WalletView />, { wrapper: wrapper() });
      await waitFor(async () =>
        expect(await text()).toHaveTextContent("Start your node to load your spendable coins"),
      );
      expect(screen.getByTestId("needs-node-sync-start")).toBeInTheDocument();
      expect(screen.queryByTestId("needs-node-sync-sync")).toBeNull();
    });
  });

  it("needs-node-sync callout shows Open Settings link when start_hsd fails", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "start_hsd") return Promise.reject(new Error("binary not found"));
      return routeInvoke({
        unlocked: true,
        canWrite: true,
        spendableDoos: 0,
        confirmedDoos: 1_400_000,
      })(cmd);
    });
    render(<WalletView />, { wrapper: wrapper() });

    const btn = await screen.findByTestId("needs-node-sync-start");
    fireEvent.click(btn);

    // After the error, the "Open Settings" escape hatch should appear.
    expect(await screen.findByTestId("needs-node-sync-settings")).toBeInTheDocument();
  });

  it("lists owned names from the cache-backed read_names command in the Your names card", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    const card = await screen.findByTestId("your-names");
    expect(await within(card).findByText(".example")).toBeInTheDocument();
    expect(within(card).getAllByTestId("your-names-row")).toHaveLength(1);
    expect(within(card).getByTestId("your-names-all")).toHaveTextContent("All 1 names");
  });

  it("Recent transactions: a covenant UPDATE shows net Amount 0 (name value carried, not spent), a send shows its amount", async () => {
    const drafts = [
      {
        id: "u1",
        walletProfileId: baseProfile.id,
        action: "update",
        status: "broadcasted",
        summary: {
          action: "update",
          // 222 HNS — the name's locked value, re-homed to your OWN new coin.
          sendTotalDoos: 222_000_000,
          feeDoos: 2620,
          changeDoos: 0,
          inputTotalDoos: 222_100_000,
          numInputs: 2,
          recipientAddress: null,
          txid: null,
          warnings: [],
          name: "ecology",
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
      {
        id: "s1",
        walletProfileId: baseProfile.id,
        action: "send_hns",
        status: "broadcasted",
        summary: {
          action: "send_hns",
          sendTotalDoos: 1_000_000,
          feeDoos: 1410,
          changeDoos: 0,
          inputTotalDoos: 1_001_410,
          numInputs: 1,
          recipientAddress: "rs1qpmy37srkkwr9psxgka4vyqkcuyqzmcx4v3r44t",
          txid: null,
          warnings: [],
          name: null,
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
    ];
    invokeMock.mockImplementation(routeInvoke({ unlocked: false, drafts }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // The UPDATE row must NOT present the 222 HNS name value as a cost...
    // With the unified table design, the action ("Update" badge) and the name
    // (.ecology, in its own Name column) live in separate <td>s. Find the row
    // by the name — that's unique in this fixture.
    const updateRow = (await screen.findByText(".ecology")).closest("tr")!;
    expect(within(updateRow).getByText("Update")).toBeInTheDocument();
    expect(screen.queryByText("222.000000")).not.toBeInTheDocument();
    // ...instead, the Amount cell surfaces the carried name value as an
    // informational "⤷ 222.000000" (net flow is still 0 — not shown as a cost),
    // in the neutral gray tone with a dotted-underline tooltip trigger.
    const carried = within(updateRow).getByTestId("activity-locked-value");
    expect(carried).toBeInTheDocument();
    expect(carried.className).toContain("text-gray-500");
    // A real send still shows its outgoing amount (short, with U+2212).
    expect(screen.getByText("\u22121")).toBeInTheDocument();
  });

  it("watch-only profiles hide spend + unlock controls", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { watchOnly: true, kind: "watch_only_xpub" } }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    expect(screen.getAllByText(/Watch-only/i).length).toBeGreaterThan(0);
    expect(screen.queryByTestId("wallet-send")).toBeNull();
    expect(screen.queryByRole("button", { name: /Unlock/i })).toBeNull();
  });
});

const secondProfile = {
  ...baseProfile,
  id: "p2",
  label: "Trading",
  receiveAddress: "rs1qsecondaddr",
  active: false,
};

describe("Last successful sync, in the readiness popover (Task 11 / S1)", () => {
  it("says Not synced yet when the profile has never synced", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { lastSyncedAt: null, lastExplorerSyncAt: null } }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.getByText("Not synced yet")).toBeInTheDocument();
  });

  it("shows a formatted timestamp once the profile has synced", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profile: { lastSyncedAt: "2026-07-10 12:00:00" } }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    // formatDate() renders the naive-UTC sqlite timestamp in the user's
    // locale — just prove it's no longer the "never synced" dash.
    expect(screen.queryByText("Not synced yet")).toBeNull();
    expect(screen.getByText(/^Last synced /)).toBeInTheDocument();
  });

  // Finding 2 (review fix): explorer-only mode never advances `lastSyncedAt`
  // (only the node-RPC step does) — `lastExplorerSyncAt` is the only
  // freshness signal that moves there, so it alone must be enough to clear
  // the dash.
  it("shows a formatted timestamp from lastExplorerSyncAt alone (explorer-only mode, no node sync)", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        profile: { lastSyncedAt: null, lastExplorerSyncAt: "2026-07-14 09:00:00" },
      }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    expect(screen.queryByText("Not synced yet")).toBeNull();
    expect(screen.getByText(/^Last synced /)).toBeInTheDocument();
  });

  // The line shows ONE timestamp — whichever sync path most recently
  // completed — rather than two separately-labeled fields (see
  // `latestTimestamp` in lib/utils.ts). Prove the newer of the two wins by
  // making the explorer timestamp older than the node one and checking the
  // rendered text matches the node timestamp's formatting, not the
  // explorer's.
  it("prefers the newer of lastSyncedAt / lastExplorerSyncAt when both are set", async () => {
    const older = "2026-01-01 00:00:00";
    const newer = "2026-07-14 09:00:00";
    invokeMock.mockImplementation(
      routeInvoke({ profile: { lastSyncedAt: newer, lastExplorerSyncAt: older } }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await openReadiness();
    // `formatDate` renders in the deterministic long form
    // ("Month DD, YYYY - HH:MM:SS", UTC-normalized) — pin down the newer
    // timestamp against that exact output.
    expect(screen.getByText(/^Last synced July 14, 2026 - 09:00:00/)).toBeInTheDocument();
    // The older timestamp must NOT appear.
    expect(screen.queryByText(/January 1, 2026/)).toBeNull();
  });
});

describe("WalletView multi-wallet management", () => {
  it("the wallet menu offers Add wallet + Manage wallets", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    expect(screen.getByRole("menuitem", { name: /Add wallet/i })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: /Manage wallets/i })).toBeInTheDocument();
  });

  it("Manage opens a modal listing all wallets; Switch activates a non-active one", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ profiles: [{ ...baseProfile, active: true }, secondProfile] }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Manage wallets/i }));

    // Both wallets listed in the dialog.
    expect(await screen.findByText("Trading")).toBeInTheDocument();
    // The non-active wallet (Trading) exposes a Switch action.
    fireEvent.click(screen.getByRole("button", { name: /^Switch$/i }));
    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "set_active_wallet_profile");
      expect(call?.[1]).toEqual({ walletProfileId: "p2" });
    });
  });

  describe("renaming a wallet", () => {
    const openManager = async () => {
      invokeMock.mockImplementation(
        routeInvoke({ profiles: [{ ...baseProfile, active: true }, secondProfile] }),
      );
      render(<WithShell />, { wrapper: wrapper() });
      await screen.findByTestId("receive-open");
      fireEvent.click(screen.getByTestId("wallet-switcher"));
      fireEvent.click(screen.getByRole("menuitem", { name: /Manage wallets/i }));
      await screen.findByText("Trading");
    };
    const renames = () => invokeMock.mock.calls.filter((c) => c[0] === "rename_wallet_profile");

    it("saves the new name for that wallet", async () => {
      await openManager();
      fireEvent.click(screen.getAllByRole("button", { name: "Rename" })[1]!);
      const input = screen.getByRole("textbox", { name: "Wallet name" });
      expect(input).toHaveValue("Trading");
      fireEvent.change(input, { target: { value: "  Long term  " } });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() =>
        expect(renames()[0]?.[1]).toEqual({ walletProfileId: "p2", label: "Long term" }),
      );
      await waitFor(() =>
        expect(screen.queryByRole("textbox", { name: "Wallet name" })).toBeNull(),
      );
    });

    it("Save waits for a real change", async () => {
      await openManager();
      fireEvent.click(screen.getAllByRole("button", { name: "Rename" })[1]!);
      const input = screen.getByRole("textbox", { name: "Wallet name" });
      expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
      fireEvent.change(input, { target: { value: "   " } });
      expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
      fireEvent.submit(input);
      expect(renames()).toHaveLength(0);
    });

    it("Escape leaves the name as it was and keeps the dialog open", async () => {
      await openManager();
      fireEvent.click(screen.getAllByRole("button", { name: "Rename" })[1]!);
      const input = screen.getByRole("textbox", { name: "Wallet name" });
      fireEvent.change(input, { target: { value: "Changed" } });
      fireEvent.keyDown(input, { key: "Escape" });
      expect(screen.queryByRole("textbox", { name: "Wallet name" })).toBeNull();
      expect(screen.getByText("Trading")).toBeInTheDocument();
      expect(renames()).toHaveLength(0);
    });

    it("a refusal stays on screen with the text kept", async () => {
      await openManager();
      const route = invokeMock.getMockImplementation()!;
      invokeMock.mockImplementation((cmd: string, args: unknown) =>
        cmd === "rename_wallet_profile"
          ? Promise.reject("A wallet name can be at most 64 characters.")
          : route(cmd, args),
      );
      fireEvent.click(screen.getAllByRole("button", { name: "Rename" })[1]!);
      const input = screen.getByRole("textbox", { name: "Wallet name" });
      fireEvent.change(input, { target: { value: "Too long" } });
      fireEvent.submit(input);
      await waitFor(() => expect(renames()).toHaveLength(1));
      await waitFor(() => expect(input).toHaveValue("Too long"));
      expect(screen.getByRole("textbox", { name: "Wallet name" })).toBeInTheDocument();
    });
  });

  it("deleting the active wallet auto-switches to a remaining one", async () => {
    // The secure window confirms a delete (backend); the page asks nothing.
    const nativeConfirm = vi.spyOn(window, "confirm");
    invokeMock.mockImplementation(
      routeInvoke({ profiles: [{ ...baseProfile, active: true }, secondProfile] }),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Manage wallets/i }));
    await screen.findByText("Trading");

    // Delete the active wallet (the first Delete button = Primary's row).
    fireEvent.click(screen.getAllByTestId("wallet-delete")[0]!);
    await waitFor(() => {
      expect(invokeMock.mock.calls.find((c) => c[0] === "delete_wallet_profile")?.[1]).toEqual({
        walletProfileId: "p1",
      });
    });
    // …then re-activates the remaining wallet (p2).
    await waitFor(() => {
      expect(invokeMock.mock.calls.find((c) => c[0] === "set_active_wallet_profile")?.[1]).toEqual({
        walletProfileId: "p2",
      });
    });
    expect(nativeConfirm).not.toHaveBeenCalled();
  });

  it("a delete declined in the secure window is silent and switches nothing", async () => {
    const route = routeInvoke({ profiles: [{ ...baseProfile, active: true }, secondProfile] });
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "delete_wallet_profile" ? Promise.reject("Confirmation declined") : route(cmd),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Manage wallets/i }));
    await screen.findByText("Trading");
    useUiStore.getState().clearToast();

    fireEvent.click(screen.getAllByTestId("wallet-delete")[0]!);
    await waitFor(() => {
      expect(invokeMock.mock.calls.some((c) => c[0] === "delete_wallet_profile")).toBe(true);
    });
    // Let the rejected mutation settle (a macrotask runs after every queued
    // microtask) before checking nothing followed it.
    await act(() => new Promise((r) => setTimeout(r, 20)));
    expect(useUiStore.getState().toastQueue).toEqual([]);
    expect(invokeMock.mock.calls.some((c) => c[0] === "set_active_wallet_profile")).toBe(false);
  });

  it("a delete the backend refuses for another reason says why", async () => {
    const route = routeInvoke({ profiles: [{ ...baseProfile, active: true }, secondProfile] });
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "delete_wallet_profile"
        ? Promise.reject("This wallet changed while you were asked to confirm.")
        : route(cmd),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Manage wallets/i }));
    await screen.findByText("Trading");
    useUiStore.getState().clearToast();

    fireEvent.click(screen.getAllByTestId("wallet-delete")[0]!);
    await waitFor(() => {
      expect(useUiStore.getState().toastQueue.map((t) => [t.type, t.message])).toEqual([
        ["error", "This wallet changed while you were asked to confirm."],
      ]);
    });
  });

  it("Add wallet → Create uses the entered label (not a hardcoded one)", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Add wallet/i }));

    // The add form opens on the chooser; pick "Create a new wallet".
    fireEvent.click(await screen.findByText(/Create a new wallet/i));
    const nameInput = screen.getByLabelText(/Wallet Name/i) as HTMLInputElement;
    fireEvent.change(nameInput, { target: { value: "Savings" } });
    fireEvent.click(screen.getByRole("button", { name: /Create in secure window/i }));

    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "secure_create_wallet");
      expect(call?.[1]).toEqual({ label: "Savings", network: "mainnet" });
    });
  });

  it("a create whose reveal was not confirmed shows the backend's reason, not success", async () => {
    const reason =
      "The wallet was not created: you did not confirm that the recovery phrase is written down. Nothing was saved.";
    const route = routeInvoke();
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "secure_create_wallet" ? Promise.reject(reason) : route(cmd),
    );
    render(<WithShell />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("wallet-switcher"));
    fireEvent.click(screen.getByRole("menuitem", { name: /Add wallet/i }));
    fireEvent.click(await screen.findByText(/Create a new wallet/i));
    useUiStore.getState().clearToast();
    fireEvent.click(screen.getByRole("button", { name: /Create in secure window/i }));

    await waitFor(() => {
      expect(useUiStore.getState().toastQueue.map((t) => [t.type, t.message])).toEqual([
        ["error", reason],
      ]);
    });
  });

  it("no active profile renders the add-wallet chooser", async () => {
    invokeMock.mockImplementation(routeInvoke({ profiles: [] }));
    render(<WalletView />, { wrapper: wrapper() });

    expect(await screen.findByText(/Import your wallet/i)).toBeInTheDocument();
    expect(screen.getByText(/Create a new wallet/i)).toBeInTheDocument();
    expect(screen.getAllByText(/Watch-only/i).length).toBeGreaterThan(0);
  });
});

// Task C: the Sync action becomes a Stop button while a background sync is
// running (calling cancel_full_sync), and the repair progress line reports
// the new, honest fields (repairCandidates is now the whole-run backlog;
// repairRemaining converges to 0) instead of the old per-window "X / Y".
function baseSyncStatus(overrides: Partial<SyncStatus>): SyncStatus {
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

describe("WalletView — sync Stop button + honest progress", () => {
  it("shows a Stop button (not Sync) while running, and Stop invokes cancel_full_sync", async () => {
    const base = routeInvoke({ unlocked: true, canWrite: true });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: true,
            step: "repair",
            progressLabel: "Repairing owned names…",
          }),
        );
      }
      if (cmd === "cancel_full_sync") return Promise.resolve(null);
      return base(cmd);
    });

    // Simulate manual sync by setting manualSync = true in the store.
    useSyncTriggerStore.setState({ manualSync: true });

    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    const stopBtn = await screen.findByRole("button", { name: /^Stop$/i });
    expect(screen.queryByRole("button", { name: /^Sync$/i })).toBeNull();

    fireEvent.click(stopBtn);
    await waitFor(() => {
      expect(invokeMock.mock.calls.some((c) => c[0] === "cancel_full_sync")).toBe(true);
    });
  });

  it("shows a plain Sync button (not Stop) when idle", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    expect(await screen.findByRole("button", { name: /^Sync$/i })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Stop$/i })).toBeNull();
  });

  it("shows 'Syncing…' (not Stop) when auto-sync is running", async () => {
    const base = routeInvoke({ unlocked: true, canWrite: true });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: true,
            step: "node",
            progressLabel: "Syncing with local node…",
          }),
        );
      }
      return base(cmd);
    });

    // Ensure manualSync is false (default — simulates auto-sync).
    useSyncTriggerStore.setState({ manualSync: false });

    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // Auto-sync: button shows "Syncing…" (disabled, with spinner), NOT "Stop".
    const syncingBtn = await screen.findByRole("button", { name: /Syncing…/i });
    expect(syncingBtn).toBeDisabled();
    expect(screen.queryByRole("button", { name: /^Stop$/i })).toBeNull();
    // No sync-status panel (only shown for manual sync).
    expect(screen.queryByTestId("sync-status")).toBeNull();
  });

  it("renders honest Checked/Owned/Remaining repair progress from the new fields", async () => {
    const base = routeInvoke({ unlocked: true, canWrite: true });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: true,
            step: "repair",
            progressLabel: "Repairing owned names…",
            repairCandidates: 540,
            repairRemaining: 535,
            repaired: 3,
          }),
        );
      }
      return base(cmd);
    });

    // Simulate manual sync by setting manualSync = true in the store.
    useSyncTriggerStore.setState({ manualSync: true });

    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    const panel = await screen.findByTestId("sync-status");
    // 540 total - 535 remaining = 5 checked so far.
    expect(panel.textContent).toMatch(/Checked: 5/);
    expect(panel.textContent).toMatch(/Owned: \+3/);
    expect(panel.textContent).toMatch(/Remaining: ~535/);
    // The old "Repaired: X / Y" wording is gone.
    expect(panel.textContent).not.toMatch(/Repaired:/);
  });
});

describe("WalletView — expiring-soon renewal in Needs you (Task 3 / C3)", () => {
  const expiringRenewals = (source: string) => ({
    walletProfileId: "p1",
    currentHeight: 260000,
    heightSource: "node",
    expiringSoonThresholdDays: 30,
    names: [
      {
        name: "urgentname",
        state: "CLOSED",
        renewalHeight: 156000,
        expiresAtHeight: 261120,
        blocksUntilExpire: 1120,
        daysUntilExpire: 7.8,
        source,
        expiringSoon: true,
      },
    ],
  });

  it("lists a chain-sourced expiring name and Renew opens its page with the raw name", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, renewals: expiringRenewals("chain") }),
    );
    render(
      <>
        <Routes>
          <Route path="/wallet" element={<WalletView />} />
          <Route path="/names/:name" element={<NameRoute />} />
        </Routes>
        <LocationProbe />
      </>,
      { wrapper: wrapper() },
    );

    const alert = await screen.findByTestId("needs-you-row");
    expect(alert.textContent).toMatch(/renew/i);
    expect(alert.textContent).toContain(".urgentname");

    fireEvent.click(within(alert).getByRole("button", { name: /^Renew$/i }));
    await waitFor(() =>
      expect(screen.getByTestId("location")).toHaveTextContent("/names/urgentname"),
    );
    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "get_name_action_capabilities");
      expect(call?.[1]).toMatchObject({ name: "urgentname" });
    });
  });

  it("does NOT list stale csv-import data", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, renewals: expiringRenewals("csv-import") }),
    );
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");
    expect(screen.queryByTestId("needs-you-row")).toBeNull();
  });

  it("lists nothing when nothing is expiring", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");
    expect(screen.queryByTestId("needs-you-row")).toBeNull();
  });
});

describe("WalletView — Recent transactions shows the name (Task 2)", () => {
  it("renders the decoded name next to the action for an 'open' draft", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        unlocked: true,
        canWrite: true,
        drafts: [
          {
            id: "d-open-1",
            walletProfileId: "p1",
            action: "open",
            status: "broadcasted",
            summary: {
              action: "open",
              sendTotalDoos: 0,
              feeDoos: 1000,
              changeDoos: 0,
              inputTotalDoos: 1000,
              numInputs: 1,
              recipientAddress: null,
              txid: null,
              warnings: [],
              name: "example",
            },
            errorMessage: null,
            txid: "abc123txid",
            confirmationHeight: null,
            purchaseLostReason: null,
            createdAt: "2026-01-01",
          },
        ],
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // Action and Name are now separate columns. The "Open" badge is in the
    // Action cell; the name ".example" is in the Name cell. Verify both exist
    // in the same row.
    // ".example" appears in both the Your names card and the Recent
    // transactions table. Find the row that also contains the "Open" badge
    // (only the drafts table uses ACTION_META badges).
    const nameCells = await screen.findAllByText(".example");
    const row = nameCells
      .map((el) => el.closest("tr"))
      .find((tr) => tr && within(tr).queryByText("Open"))!;
    expect(row).toBeTruthy();
    expect(within(row!).getByText("Open")).toBeInTheDocument();
  });

  it("shows no name fragment when the draft summary has no name (e.g. a plain send)", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        unlocked: true,
        canWrite: true,
        drafts: [
          {
            id: "d-send-1",
            walletProfileId: "p1",
            action: "send_hns",
            status: "confirmed",
            summary: {
              action: "send_hns",
              sendTotalDoos: 1_000_000,
              feeDoos: 1410,
              changeDoos: 0,
              inputTotalDoos: 1_000_000,
              numInputs: 1,
              recipientAddress: "rs1qexample",
              txid: null,
              warnings: [],
            },
            errorMessage: null,
            txid: "def456txid",
            confirmationHeight: 500,
            purchaseLostReason: null,
            createdAt: "2026-01-01",
          },
        ],
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // With the unified design, `send_hns` (not in ACTION_META) falls back to
    // the "Other" badge. Find the row by its unique txid fragment. The Name
    // cell should be an em-dash (—) since summary.name is absent — the row
    // must contain NO ".<something>" name fragment anywhere.
    const row = await screen.findByTestId("recent-activity-row");
    // No ".foo" style name link anywhere in the row.
    expect(row.textContent).not.toMatch(/\.[a-z]/i);
  });
});

describe("WalletView — Receive dialog (address, QR, xpub)", () => {
  const REAL_XPUB =
    "xpub6CUGRUonZSQ4TWtTMmzXdrXDtypWKiKrhko4egpiMZbpiaQL2jkwSB1icqYh2cfDfVxdx4df189oLKnC5fSwqPfgyP3hooxujYzAu3fDVmz";

  const openReceive = async () => {
    await screen.findByTestId("receive-open");
    fireEvent.click(screen.getByTestId("receive-open"));
    return screen.getByTestId("receive-dialog");
  };

  it("shows the FULL account xpub (not truncated) under Advanced", async () => {
    invokeMock.mockImplementation(routeInvoke({ profile: { accountXpub: REAL_XPUB } }));
    render(<WalletView />, { wrapper: wrapper() });

    const dialog = await openReceive();
    expect(within(dialog).getByText(/Advanced: account public key \(xpub\)/i)).toBeInTheDocument();
    expect(screen.getByTestId("account-xpub-value")).toHaveTextContent(REAL_XPUB);
    expect(within(dialog).getByText(/single-signature wallet/i)).toBeInTheDocument();
  });

  it("Copy writes the exact xpub to the clipboard and flips the label to 'Copied!'", async () => {
    invokeMock.mockImplementation(routeInvoke({ profile: { accountXpub: REAL_XPUB } }));
    render(<WalletView />, { wrapper: wrapper() });

    await openReceive();
    const copyBtn = screen.getByTestId("copy-xpub");
    expect(copyBtn).toHaveTextContent(/Copy public key/i);

    fireEvent.click(copyBtn);

    await waitFor(() => {
      expect(clipboardWriteMock).toHaveBeenCalledWith(REAL_XPUB);
    });
    await waitFor(() => {
      expect(screen.getByTestId("copy-xpub")).toHaveTextContent(/Copied!/i);
    });
  });

  it("works for watch-only profiles too (they also carry an accountXpub)", async () => {
    invokeMock.mockImplementation(
      routeInvoke({
        profile: { accountXpub: REAL_XPUB, watchOnly: true, kind: "watch_only_xpub" },
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    await openReceive();
    expect(screen.getByTestId("account-xpub-value")).toHaveTextContent(REAL_XPUB);
  });

  it("the xpub disclosure is closed by default and opens on click", async () => {
    invokeMock.mockImplementation(routeInvoke({ profile: { accountXpub: REAL_XPUB } }));
    render(<WalletView />, { wrapper: wrapper() });

    await openReceive();
    const toggle = screen.getByRole("button", { name: /Advanced: account public key/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("account-xpub-value")).toHaveTextContent(REAL_XPUB);
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
  });

  it("Copy address writes the receive address to the clipboard", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });

    await openReceive();
    fireEvent.click(screen.getByRole("button", { name: /Copy address/i }));
    await waitFor(() => {
      expect(clipboardWriteMock).toHaveBeenCalledWith("rs1qexamplereceiveaddr");
    });
  });

  it("the QR shows at once, with no toggle", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });

    const dialog = await openReceive();
    expect(dialog.querySelector("svg")).not.toBeNull();
    expect(screen.queryByRole("button", { name: /Show QR/i })).toBeNull();
  });
});

describe("WalletView — density cleanup (Disclosure + CopyField regroup)", () => {
  it("Recent activity card renders classified rows from read_action_history and links to /activity", async () => {
    // Unix seconds for 2026-07-24 12:00:00 UTC — locks the long-date
    // assertion to a known "July 24, 2026 - 12:00:00" output regardless of
    // the runner's timezone (formatDate uses UTC-normalized parsing).
    const unix = Math.floor(Date.UTC(2026, 6, 24, 12) / 1000);
    invokeMock.mockImplementation(
      routeInvoke({
        history: [
          {
            txid: "aa",
            action: "receive",
            name: null,
            nameHash: null,
            valueDoos: 100_000_000,
            direction: "receive",
            height: 100,
            time: unix,
            confirmed: true,
            counterparty: null,
          },
          {
            txid: "bb",
            action: "bid",
            name: "foo",
            nameHash: "deadbeef",
            // Self-homed BID: net-external flow is 0 (matches the drafts
            // card's `netSpendDoos`).
            valueDoos: 0,
            direction: "send",
            height: 200,
            time: unix,
            confirmed: true,
            counterparty: null,
          },
        ],
      }),
    );
    render(<WalletView />, { wrapper: wrapper() });

    // "Recent activity" header should appear, and the classified rows.
    await waitFor(() => expect(screen.getByText("Recent activity")).toBeInTheDocument());
    // A row with the decoded name shows up as `.foo` inside a table cell.
    const card = screen.getByTestId("recent-activity");
    await waitFor(() =>
      expect(
        within(card).getByText((_, el) => el?.tagName === "BUTTON" && el.textContent === ".foo"),
      ).toBeInTheDocument(),
    );
    // "All activity →" routes to /activity.
    expect(within(card).getByRole("button", { name: /All activity/ })).toBeInTheDocument();
    // A self-homed BID (net 0) is neutral gray, never red; a receive is green "+".
    const amounts = within(card).getAllByTestId("activity-amount");
    const zero = amounts.find((el) => el.textContent === "0")!;
    expect(zero.className).toContain("text-gray-500");
    expect(zero.className).not.toContain("text-red-600");
    expect(amounts.find((el) => el.textContent === "+100")!.className).toContain("text-green-600");
    // Compact UTC date + time, never the locale-dependent "24/07/2026".
    expect(within(card).getAllByText("Jul 24, 2026 · 12:00").length).toBeGreaterThan(0);
  });
});

describe("WalletView — canonical table design", () => {
  it("the Your names and Recent activity tables follow the unified contract", async () => {
    // A minimal fixture that guarantees every table renders at least one
    // row: one owned name (Your names + Recent activity via history) and
    // one draft (Recent transactions).
    const drafts = [
      {
        id: "d1",
        walletProfileId: baseProfile.id,
        action: "send_hns",
        status: "confirmed",
        summary: {
          action: "send_hns",
          sendTotalDoos: 1_000_000,
          feeDoos: 1410,
          changeDoos: 0,
          inputTotalDoos: 1_001_410,
          numInputs: 1,
          recipientAddress: "rs1qexample",
          txid: null,
          warnings: [],
          name: null,
        },
        errorMessage: null,
        txid: "abc123txid",
        confirmationHeight: 500,
        purchaseLostReason: null,
        createdAt: "2026-07-22",
      },
    ];
    const history = [
      {
        txid: "aa",
        action: "receive",
        name: null,
        nameHash: null,
        valueDoos: 100_000_000,
        direction: "receive",
        height: 100,
        time: 1_700_000_000,
        confirmed: true,
        counterparty: null,
      },
    ];
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true, drafts, history }));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    // Wait for all three tables to be populated. `.example` = Your names
    // (from routeInvoke's default `read_names`), the draft txid slice =
    // Recent transactions, "Receive" badge (SPAN, not filter option) =
    // Recent activity.
    await screen.findAllByText(".example");
    await waitFor(() => expect(screen.getAllByTestId("recent-activity-row")).toHaveLength(2));

    const { assertCanonicalTable } = await import("../../test/canonicalTable");
    const tables = Array.from(document.querySelectorAll("table"));
    // Your names + Merged Recent activity (on-chain + drafts) = 2 tables.
    expect(tables.length).toBe(2);
    tables.forEach((t, i) => {
      assertCanonicalTable(t as HTMLTableElement, { name: `WalletView#${i}` });
    });
  });
});

describe("WalletView — Recent transactions amount tone", () => {
  it("outgoing sends render gray-900 (−1), self-homed updates render neutral (⤷ 222)", async () => {
    const drafts = [
      {
        id: "d-update",
        walletProfileId: baseProfile.id,
        action: "update",
        status: "broadcasted",
        summary: {
          action: "update",
          sendTotalDoos: 222_000_000, // name value, self-homed
          feeDoos: 2620,
          changeDoos: 0,
          inputTotalDoos: 222_100_000,
          numInputs: 2,
          recipientAddress: null, // null = self-homed
          txid: null,
          warnings: [],
          name: "ecology",
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
      {
        id: "d-send",
        walletProfileId: baseProfile.id,
        action: "send_hns",
        status: "confirmed",
        summary: {
          action: "send_hns",
          sendTotalDoos: 1_000_000, // real spend
          feeDoos: 1410,
          changeDoos: 0,
          inputTotalDoos: 1_001_410,
          numInputs: 1,
          recipientAddress: "rs1qexample", // non-null = external recipient
          txid: null,
          warnings: [],
          name: null,
        },
        errorMessage: null,
        txid: "abc123txid",
        confirmationHeight: 500,
        purchaseLostReason: null,
        createdAt: "2026-07-22",
      },
    ];
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true, drafts }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    // Self-homed UPDATE: amount cell shows the carried name value as
    // "⤷ 222.000000" in neutral gray — not a red spend.
    const updateRow = (await screen.findByText(".ecology")).closest("tr")!;
    const carriedCell = within(updateRow).getByTestId("activity-locked-value");
    expect(carriedCell.className).toContain("text-gray-500");
    expect(carriedCell.className).not.toContain("text-red-600");

    // Outgoing SEND: "−1" in gray-900 — red is only for errors (DESIGN_SYSTEM).
    const sendAmountCell = screen.getByText("\u22121");
    expect(sendAmountCell.className).toContain("text-gray-900");
    expect(sendAmountCell.className).not.toContain("text-red-600");
  });
});

describe("WalletView — Recent transactions Badge labels", () => {
  it("known actions render title-cased badges; unknown actions fall back to 'Other'", async () => {
    const drafts = [
      {
        id: "d-open",
        walletProfileId: baseProfile.id,
        action: "open",
        status: "broadcasted",
        summary: {
          action: "open",
          sendTotalDoos: 0,
          feeDoos: 1000,
          changeDoos: 0,
          inputTotalDoos: 1000,
          numInputs: 1,
          recipientAddress: null,
          txid: null,
          warnings: [],
          name: "hello",
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
      {
        id: "d-bid",
        walletProfileId: baseProfile.id,
        action: "bid",
        status: "broadcasted",
        summary: {
          action: "bid",
          sendTotalDoos: 5_000_000,
          feeDoos: 2000,
          changeDoos: 0,
          inputTotalDoos: 5_002_000,
          numInputs: 1,
          recipientAddress: null,
          txid: null,
          warnings: [],
          name: "hello",
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
      {
        id: "d-unknown",
        walletProfileId: baseProfile.id,
        action: "some_future_action",
        status: "broadcasted",
        summary: {
          action: "some_future_action",
          sendTotalDoos: 0,
          feeDoos: 500,
          changeDoos: 0,
          inputTotalDoos: 500,
          numInputs: 1,
          recipientAddress: null,
          txid: null,
          warnings: [],
        },
        errorMessage: null,
        txid: null,
        createdAt: "2026-07-22",
      },
    ];
    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true, drafts }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    // Known action badges: "Open" and "Bid" (title-cased).
    const openBadge = await screen.findByText("Open");
    expect(openBadge.tagName).toBe("SPAN");
    const bidBadge = screen.getByText("Bid");
    expect(bidBadge.tagName).toBe("SPAN");

    // Unknown action falls back to "Other" badge.
    const otherBadge = screen.getByText("Other");
    expect(otherBadge.tagName).toBe("SPAN");
  });
});

describe("WalletView — keyboard S key (wallet:send)", () => {
  it("shows a toast when canWrite is false (read-only / locked)", async () => {
    // Import the stores/bus we need to inspect.
    const { useUiStore } = await import("../../stores/ui");
    const { dispatchAction } = await import("../../lib/actionBus");

    invokeMock.mockImplementation(routeInvoke({ unlocked: false, canWrite: false }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    // Clear any pre-existing toasts.
    useUiStore.getState().clearToast();

    // Dispatch the same action the hotkey hook would fire.
    act(() => {
      dispatchAction("wallet:send");
    });

    // The handler should have enqueued a toast with the reason.
    const queue = useUiStore.getState().toastQueue;
    expect(queue.length).toBeGreaterThan(0);
    expect(queue[0]!.message).toMatch(/unlock|sign|sync|connect/i);
    expect(queue[0]!.type).toBe("info");

    // And the Send modal should NOT be open.
    expect(screen.queryByText(/Recipient address/i)).not.toBeInTheDocument();
  });

  it("opens the Send modal when canWrite is true", async () => {
    const { useUiStore } = await import("../../stores/ui");
    const { dispatchAction } = await import("../../lib/actionBus");

    invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");

    useUiStore.getState().clearToast();
    act(() => {
      dispatchAction("wallet:send");
    });

    // The Send modal should open (it has a "Recipient address" placeholder).
    await waitFor(() => {
      expect(screen.getByPlaceholderText(/rs1q/i)).toBeInTheDocument();
    });

    // No toast should have been shown.
    expect(useUiStore.getState().toastQueue.length).toBe(0);
  });

  describe("action-bus handlers", () => {
    it("wallet:openReceive opens the Receive dialog", async () => {
      const { dispatchAction } = await import("../../lib/actionBus");
      invokeMock.mockImplementation(routeInvoke({ unlocked: true }));
      render(<WalletView />, { wrapper: wrapper() });

      await screen.findByTestId("receive-open");
      expect(screen.queryByTestId("receive-dialog")).toBeNull();
      act(() => {
        dispatchAction("wallet:openReceive");
      });
      await waitFor(() => expect(screen.getByTestId("receive-dialog")).toBeInTheDocument());
    });

    it("wallet:toggleLock when unlocked calls handleLock", async () => {
      const { dispatchAction } = await import("../../lib/actionBus");
      invokeMock.mockImplementation(routeInvoke({ unlocked: true, canWrite: true }));
      render(<WithShell />, { wrapper: wrapper() });

      // The sidebar lock offers Lock while the signer is unlocked.
      await waitFor(() =>
        expect(screen.getByTestId("sidebar-lock")).toHaveAccessibleName("Lock the signer"),
      );

      // Dispatch toggleLock
      act(() => {
        dispatchAction("wallet:toggleLock");
      });

      // Lock command should be invoked
      await waitFor(() => {
        expect(invokeMock).toHaveBeenCalledWith("lock_local_signer", {});
      });
    });

    it("wallet:toggleLock when locked calls handleUnlock", async () => {
      const { dispatchAction } = await import("../../lib/actionBus");
      invokeMock.mockImplementation(routeInvoke({ unlocked: false, canWrite: false }));
      render(<WalletView />, { wrapper: wrapper() });
      await screen.findByTestId("receive-open");

      // Dispatch toggleLock
      act(() => {
        dispatchAction("wallet:toggleLock");
      });

      // Unlock command should be invoked
      await waitFor(() => {
        expect(invokeMock).toHaveBeenCalledWith(
          "unlock_local_signer",
          expect.objectContaining({ walletProfileId: "p1" }),
        );
      });
    });
  });
});

describe("WalletView — Your names Status column", () => {
  const capsBase = {
    name: "n",
    phase: "CLOSED",
    taskState: "unavailableOther",
    ownsName: false,
    nameIsRegistered: false,
    transferPending: false,
    redeemableRevealCount: 0,
    redeemableValueDoos: 0,
    hasBidCommitment: false,
    hasBidCoin: false,
    hasRevealCoin: false,
    hasOwnerCoin: false,
    revealTxid: null,
    bidValueDoos: null,
    lockupValueDoos: null,
    myBidCount: 0,
    canOpen: { allowed: false, reason: null },
    canBid: { allowed: false, reason: null },
    canReveal: { allowed: false, reason: null },
    canRedeem: { allowed: false, reason: null },
    canRegister: { allowed: false, reason: null },
    canUpdate: { allowed: false, reason: null },
    canTransfer: { allowed: false, reason: null },
    canFinalize: { allowed: false, reason: null },
    canCancelTransfer: { allowed: false, reason: null },
    canRenew: { allowed: false, reason: null },
    canRevoke: { allowed: false, reason: null },
    nextActionKey: null,
    nextActionLabel: null,
    nextActionReason: null,
    countdownLabel: null,
    countdownBlocks: null,
    countdownHours: null,
  };

  // Your names lists the Owned chip's rows, so "All N names" opens N rows on
  // /names?filter=owned; a won name sits in In auction until it's registered.
  it("leaves a won name to Needs you: it is not owned until registered", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_names_action_capabilities") {
        return Promise.resolve([
          {
            name: "wonname",
            phase: "CLOSED",
            taskState: "wonNeedsRegister",
            ownsName: true,
            nameIsRegistered: false,
            transferPending: false,
            redeemableRevealCount: 0,
            redeemableValueDoos: 0,
            hasBidCommitment: false,
            hasBidCoin: false,
            hasRevealCoin: true,
            hasOwnerCoin: true,
            revealTxid: null,
            bidValueDoos: null,
            lockupValueDoos: null,
            myBidCount: 0,
            canOpen: { allowed: false, reason: null },
            canBid: { allowed: false, reason: null },
            canReveal: { allowed: false, reason: null },
            canRedeem: { allowed: false, reason: null },
            canRegister: { allowed: true, reason: null },
            canUpdate: { allowed: false, reason: null },
            canTransfer: { allowed: false, reason: null },
            canFinalize: { allowed: false, reason: null },
            canCancelTransfer: { allowed: false, reason: null },
            canRenew: { allowed: false, reason: null },
            canRevoke: { allowed: false, reason: null },
            nextActionKey: "REGISTER",
            nextActionLabel: "Register Name",
            nextActionReason: null,
            countdownLabel: null,
            countdownBlocks: null,
            countdownHours: null,
          },
        ]);
      }
      return routeInvoke({
        names: [
          {
            name: "wonname",
            state: "CLOSED",
            height: 100,
            renewal: 200,
            owner: { hash: "tx1", index: 0 },
            registered: false,
            stats: null,
          },
        ],
      })(cmd);
    });

    render(<WalletView />, { wrapper: wrapper() });

    // A won name isn't owned yet (DESIGN_SYSTEM §4 Counts: Your names = the
    // Owned chip); Needs you carries its Register instead.
    await waitFor(() =>
      expect(screen.getByTestId("needs-you")).toHaveTextContent("register it to make it yours"),
    );
    expect(screen.queryByTestId("your-names-row")).toBeNull();
    expect(screen.getByTestId("your-names-all")).toHaveTextContent("All 0 names");
  });

  // Reported live: the row read "Owned" while the modal it opens was headed
  // "Redeem · waiting for a block". The modal and the auctions list both
  // defer to what is in flight; this column was the last one still printing
  // the task as though nothing had been sent.
  it("defers to what is in flight, like the modal it opens", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_names_action_capabilities") {
        return Promise.resolve([
          {
            ...capsBase,
            name: "redeeming",
            taskState: "lostNeedsRedeem",
            ownsName: true,
            nameIsRegistered: true,
            canRedeem: { allowed: true, reason: null },
            pendingBroadcastAction: "redeem",
          },
        ]);
      }
      return routeInvoke({
        names: [
          {
            name: "redeeming",
            state: "CLOSED",
            height: 100,
            renewal: 200,
            owner: { hash: "tx1", index: 0 },
            registered: true,
            stats: null,
          },
        ],
      })(cmd);
    });

    render(<WalletView />, { wrapper: wrapper() });

    expect(await screen.findByText(/waiting for a block/i)).toBeInTheDocument();
  });
});

describe("WalletView — balance card names a node that can't report the wallet's coins", () => {
  // The reasons `run_sync_steps` records in `SyncStatus.errors` when the node
  // step is not authoritative, as the backend writes them.
  const NO_ADDRESS_INDEX =
    "address index not enabled on this hsd node: restart hsd with --index-address and --index-tx (the node's coins were not synced, and nothing was marked spent)";
  const BEFORE_HSD_7 =
    "the node's coins were not synced: Node RPC error: this hsd node does not report its indexes (hsd older than 7.0): update hsd to 7.0 or newer";

  function withSyncErrors(errors: string[]) {
    const base = routeInvoke({ spendableDoos: 0 });
    return (cmd: string) =>
      cmd === "get_sync_status"
        ? Promise.resolve(baseSyncStatus({ finishedAt: "2026-10-21T10:00:00Z", errors }))
        : base(cmd);
  }

  it("shows the address-index reason next to the balance after an idle sync", async () => {
    invokeMock.mockImplementation(withSyncErrors(["explorer: status 403", NO_ADDRESS_INDEX]));
    render(<WalletView />, { wrapper: wrapper() });

    const line = await screen.findByTestId("balance-node-not-authoritative");
    expect(line.textContent).toBe(
      `Your node can't report this wallet's coins: ${NO_ADDRESS_INDEX}`,
    );
  });

  it("shows an hsd older than 7.0 as such", async () => {
    invokeMock.mockImplementation(withSyncErrors([BEFORE_HSD_7]));
    render(<WalletView />, { wrapper: wrapper() });

    const line = await screen.findByTestId("balance-node-not-authoritative");
    expect(line.textContent).toBe(`Your node can't report this wallet's coins: ${BEFORE_HSD_7}`);
  });

  it("shows the line for the profile the sync ran for and hides it after a switch", async () => {
    const state = { running: true, activeId: "p1" };
    const profiles = () => [
      { ...baseProfile, id: "p1", label: "Primary", active: state.activeId === "p1" },
      { ...baseProfile, id: "p2", label: "Second", active: state.activeId === "p2" },
    ];
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: state.running,
            finishedAt: state.running ? null : "2026-10-21T10:00:00Z",
            errors: state.running ? [] : [NO_ADDRESS_INDEX],
          }),
        );
      }
      if (cmd === "list_wallet_profiles") return Promise.resolve(profiles());
      return routeInvoke({ spendableDoos: 0 })(cmd);
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={["/wallet"]}>
          <WithShell />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByTestId("receive-open");
    await waitFor(() =>
      expect(invokeMock.mock.calls.some((c) => c[0] === "get_sync_status")).toBe(true),
    );

    // The sync ends while p1 is active.
    state.running = false;
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["sync", "status"] });
    });
    expect(await screen.findByTestId("balance-node-not-authoritative")).toBeInTheDocument();

    // Another profile becomes active; the status still carries p1's errors.
    state.activeId = "p2";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["wallet"] });
    });
    await screen.findByText("Second");
    await waitFor(() => expect(screen.queryByTestId("balance-node-not-authoritative")).toBeNull());
  });

  it("attributes a sync to the profile active when it started, not when it ended", async () => {
    const state = { running: true, activeId: "p1" };
    const profiles = () => [
      { ...baseProfile, id: "p1", label: "Primary", active: state.activeId === "p1" },
      { ...baseProfile, id: "p2", label: "Second", active: state.activeId === "p2" },
    ];
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: state.running,
            finishedAt: state.running ? null : "2026-10-21T10:00:00Z",
            errors: state.running ? [] : [NO_ADDRESS_INDEX],
          }),
        );
      }
      if (cmd === "list_wallet_profiles") return Promise.resolve(profiles());
      return routeInvoke({ spendableDoos: 0 })(cmd);
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={["/wallet"]}>
          <WithShell />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByTestId("receive-open");
    await waitFor(() =>
      expect(queryClient.getQueryData<SyncStatus>(["sync", "status"])?.running).toBe(true),
    );
    await act(async () => {});

    // The user switches profile while the sync runs, then it ends.
    state.activeId = "p2";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["wallet"] });
    });
    await screen.findByText("Second");
    state.running = false;
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["sync", "status"] });
    });
    await waitFor(() =>
      expect(queryClient.getQueryData<SyncStatus>(["sync", "status"])?.running).toBe(false),
    );
    await act(async () => {});
    expect(screen.queryByTestId("balance-node-not-authoritative")).toBeNull();

    // Back on the profile it ran for, the reason shows.
    state.activeId = "p1";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["wallet"] });
    });
    expect(await screen.findByTestId("balance-node-not-authoritative")).toBeInTheDocument();
  });

  it("attributes a run first seen while the profile list loads to the profile that loads", async () => {
    const state = { running: true, activeId: "p1" };
    let releaseProfiles: () => void = () => {};
    const gate = new Promise<void>((resolve) => (releaseProfiles = resolve));
    let firstProfileRead = true;
    const profiles = () => [
      { ...baseProfile, id: "p1", label: "Primary", active: state.activeId === "p1" },
      { ...baseProfile, id: "p2", label: "Second", active: state.activeId === "p2" },
    ];
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") {
        return Promise.resolve(
          baseSyncStatus({
            running: state.running,
            startedAt: "2026-10-21T09:00:00Z",
            finishedAt: state.running ? null : "2026-10-21T10:00:00Z",
            errors: state.running ? [] : [NO_ADDRESS_INDEX],
          }),
        );
      }
      if (cmd === "list_wallet_profiles") {
        if (firstProfileRead) {
          firstProfileRead = false;
          return gate.then(profiles);
        }
        return Promise.resolve(profiles());
      }
      return routeInvoke({ spendableDoos: 0 })(cmd);
    });
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={["/wallet"]}>
          <WithShell />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    // The run is seen while the profile list is still loading.
    await waitFor(() =>
      expect(queryClient.getQueryData<SyncStatus>(["sync", "status"])?.running).toBe(true),
    );
    await act(async () => {
      releaseProfiles();
    });
    await screen.findByTestId("receive-open");

    state.activeId = "p2";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["wallet"] });
    });
    await screen.findByText("Second");
    state.running = false;
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: ["sync", "status"] });
    });
    await waitFor(() =>
      expect(queryClient.getQueryData<SyncStatus>(["sync", "status"])?.running).toBe(false),
    );
    await act(async () => {});
    expect(screen.queryByTestId("balance-node-not-authoritative")).toBeNull();
  });

  it("shows no line when the run's errors are not about the node's coins", async () => {
    invokeMock.mockImplementation(withSyncErrors(["explorer: status 403"]));
    render(<WalletView />, { wrapper: wrapper() });

    await screen.findByTestId("receive-open");
    await waitFor(() =>
      expect(invokeMock.mock.calls.some((c) => c[0] === "get_sync_status")).toBe(true),
    );
    expect(screen.queryByTestId("balance-node-not-authoritative")).toBeNull();
  });
});

describe("WalletView — one capability fetch", () => {
  it("Needs you and the Your names card share one get_names_action_capabilities call", async () => {
    invokeMock.mockImplementation(routeInvoke());
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("receive-open");
    await waitFor(() =>
      expect(
        invokeMock.mock.calls.filter((c) => c[0] === "get_names_action_capabilities"),
      ).toHaveLength(1),
    );
  });
});

describe("WalletView — Renew all in Needs you", () => {
  const renewCap = (name: string, allowed: boolean) => ({
    name,
    phase: "CLOSED",
    taskState: "expiringSoon",
    ownsName: true,
    nameIsRegistered: true,
    transferPending: false,
    redeemableRevealCount: 0,
    redeemableValueDoos: 0,
    hasBidCommitment: false,
    hasBidCoin: false,
    hasRevealCoin: false,
    hasOwnerCoin: true,
    revealTxid: null,
    bidValueDoos: null,
    lockupValueDoos: null,
    myBidCount: 0,
    canOpen: { allowed: false, reason: null },
    canBid: { allowed: false, reason: null },
    canReveal: { allowed: false, reason: null },
    canRedeem: { allowed: false, reason: null },
    canRegister: { allowed: false, reason: null },
    canUpdate: { allowed: true, reason: null },
    canTransfer: { allowed: true, reason: null },
    canFinalize: { allowed: false, reason: null },
    canCancelTransfer: { allowed: false, reason: null },
    canRenew: { allowed, reason: allowed ? null : "listed for sale" },
    canRevoke: { allowed: true, reason: null },
    nextActionKey: "RENEW",
    nextActionLabel: "Renew",
    nextActionReason: null,
    countdownLabel: null,
    countdownBlocks: 100,
    countdownHours: 16,
  });
  const route = (canWrite: boolean) => {
    const base = routeInvoke({
      unlocked: canWrite,
      canWrite,
      names: threeNames(["alpha", "beta", "listed"]),
    });
    return (cmd: string) => {
      if (cmd === "get_names_action_capabilities") {
        return Promise.resolve([
          renewCap("alpha", true),
          renewCap("beta", true),
          renewCap("listed", false),
        ]);
      }
      if (cmd === "build_batch_renew_draft") {
        return Promise.resolve({
          id: "d1",
          status: "draft",
          summary: { feeDoos: 1410, sendTotalDoos: 0 },
        });
      }
      return base(cmd);
    };
  };

  it("renews every name that can be renewed now, after one confirmation", async () => {
    invokeMock.mockImplementation(route(true));
    render(<WalletView />, { wrapper: wrapper() });
    const button = await screen.findByTestId("needs-you-renew-all");
    expect(button).toHaveTextContent("Renew all 2");
    fireEvent.click(button);

    expect(await screen.findByText(/Confirm batch renew/i)).toBeInTheDocument();
    const call = invokeMock.mock.calls.find((c) => c[0] === "build_batch_renew_draft");
    expect((call?.[1] as { names: string[] }).names).toEqual(["alpha", "beta"]);
    // Nothing is signed before the confirmation.
    expect(invokeMock.mock.calls.some((c) => c[0] === "sign_tx_draft")).toBe(false);
  });

  it("a press on the notification opens the confirmation, and only once", async () => {
    invokeMock.mockImplementation(route(true));
    render(<WalletView />, { wrapper: wrapper(`/?renewAll=${baseProfile.id}`) });
    expect(await screen.findByText(/Confirm batch renew/i)).toBeInTheDocument();
    const calls = invokeMock.mock.calls.filter((c) => c[0] === "build_batch_renew_draft");
    expect(calls).toHaveLength(1);
    expect((calls[0]?.[1] as { names: string[] }).names).toEqual(["alpha", "beta"]);
  });

  it("a press on the notification builds nothing while this wallet cannot send", async () => {
    invokeMock.mockImplementation(route(false));
    render(<WalletView />, { wrapper: wrapper(`/?renewAll=${baseProfile.id}`) });
    await screen.findByTestId("needs-you-renew-all");
    await waitFor(() =>
      expect(invokeMock.mock.calls.some((c) => c[0] === "get_names_action_capabilities")).toBe(
        true,
      ),
    );
    expect(invokeMock.mock.calls.some((c) => c[0] === "build_batch_renew_draft")).toBe(false);
  });

  it("a press for another wallet renews nothing here and says so", async () => {
    useUiStore.setState({ toastQueue: [] });
    invokeMock.mockImplementation(route(true));
    render(<WalletView />, { wrapper: wrapper("/?renewAll=another-wallet") });
    await screen.findByTestId("needs-you-renew-all");
    await waitFor(() =>
      expect(useUiStore.getState().toastQueue.map((t) => t.message)).toContainEqual(
        expect.stringContaining("another wallet"),
      ),
    );
    expect(invokeMock.mock.calls.some((c) => c[0] === "build_batch_renew_draft")).toBe(false);
  });

  it("stays off while this wallet cannot send", async () => {
    invokeMock.mockImplementation(route(false));
    render(<WalletView />, { wrapper: wrapper() });
    expect(await screen.findByTestId("needs-you-renew-all")).toBeDisabled();
  });
});

const threeNames = (names: string[]) =>
  names.map((name) => ({
    name,
    state: "CLOSED",
    height: 100,
    renewal: 200,
    owner: { hash: "tx1", index: 0 },
    stats: null,
  }));

// The Wallet page's Owned Names table moved to the Names page.
describe("NamesView — the owned names table (moved from Wallet)", () => {
  const renderNames = () =>
    render(
      <>
        <Routes>
          <Route path="/names" element={<NamesView />} />
          <Route path="/names/:name" element={<NameRoute />} />
        </Routes>
        <LocationProbe />
      </>,
      { wrapper: wrapper("/names") },
    );

  const multiNames = [
    {
      name: "example",
      state: "CLOSED",
      height: 100,
      renewal: 200,
      owner: { hash: "tx1", index: 0 },
      stats: null,
    },
    {
      name: "another",
      state: "CLOSED",
      height: 101,
      renewal: 201,
      owner: { hash: "tx2", index: 0 },
      stats: null,
    },
    // "козёл" (Russian for "goat") — its ACE/raw form is xn--g1afek0h.
    {
      name: "xn--g1afek0h",
      state: "CLOSED",
      height: 102,
      renewal: 202,
      owner: { hash: "tx3", index: 0 },
      stats: null,
    },
  ];

  // A row opens its name, and its inner controls act on their own: pressing
  // one must never also open the name as the click bubbles.
  it("clicking a block link in a row opens only the block dialog", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false }));
    renderNames();
    await screen.findByText(".example");

    fireEvent.click(screen.getByRole("button", { name: "#100" }));

    const dialogs = await screen.findAllByRole("dialog");
    expect(dialogs).toHaveLength(1);
    // …and it is the block dialog, not the name one the row would have opened.
    expect(dialogs[0]).toHaveTextContent(/Block #100/i);
  });

  it("checking the select box in a row does not open the name dialog", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false }));
    renderNames();
    await screen.findByText(".example");

    fireEvent.click(screen.getByLabelText(/^Select example$/i));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("clicking the row itself opens the name's page, and no dialog", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false }));
    renderNames();
    fireEvent.click(await screen.findByTestId("names-row"));
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent("/names/example"));
    expect(screen.queryByRole("dialog")).toBeNull();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("read_name_info", { name: "example" }),
    );
  });

  it("filter: narrows by ASCII substring, unicode substring, and clears back to full list", async () => {
    invokeMock.mockImplementation(routeInvoke({ unlocked: false, names: multiNames }));
    renderNames();

    // All three rows present up front, including the decoded unicode name.
    expect(await screen.findByText(".example")).toBeInTheDocument();
    expect(screen.getByText(".another")).toBeInTheDocument();
    expect(screen.getByText(".козёл")).toBeInTheDocument();
    const count = screen.getByTestId("names-count");
    expect(count).toHaveTextContent("3 names");

    const filterInput = screen.getByTestId("names-filter");

    // ASCII substring narrows to the matching raw name.
    fireEvent.change(filterInput, { target: { value: "exam" } });
    expect(screen.getByText(".example")).toBeInTheDocument();
    expect(screen.queryByText(".another")).toBeNull();
    expect(screen.queryByText(".козёл")).toBeNull();
    expect(count).toHaveTextContent("1 of 3");

    // Unicode substring that only appears in the decoded displayName still
    // finds the underlying xn-- row.
    fireEvent.change(filterInput, { target: { value: "коз" } });
    expect(screen.getByText(".козёл")).toBeInTheDocument();
    expect(screen.queryByText(".example")).toBeNull();
    expect(screen.queryByText(".another")).toBeNull();
    expect(count).toHaveTextContent("1 of 3");

    // A query matching nothing shows a message instead of an empty table.
    fireEvent.change(filterInput, { target: { value: "zzzznotfound" } });
    expect(screen.getByTestId("names-empty")).toHaveTextContent('No names match "zzzznotfound"');
    expect(count).toHaveTextContent("0 of 3");

    // Clearing the input restores the full list.
    fireEvent.change(filterInput, { target: { value: "" } });
    expect(screen.getByText(".example")).toBeInTheDocument();
    expect(screen.getByText(".another")).toBeInTheDocument();
    expect(screen.getByText(".козёл")).toBeInTheDocument();
    expect(count).toHaveTextContent("3 names");
  });

  it("renders the decoded Unicode form of an xn-- name, but sends the RAW name to the backend on open", async () => {
    invokeMock.mockImplementation(
      routeInvoke({ unlocked: true, canWrite: true, names: threeNames(["xn--e1adigm"]) }),
    );
    renderNames();

    // The table renders the decoded Unicode label ("козел" is the Cyrillic
    // decoding of xn--e1adigm), with the raw ACE form alongside it.
    expect(await screen.findByText(".козел")).toBeInTheDocument();
    expect(screen.queryByText(".xn--e1adigm")).toBeNull();

    fireEvent.click(screen.getByTestId("names-row"));

    // Opening the name page must query the backend with the RAW on-chain
    // name — punycode decoding is display-only and must never leak into an
    // invoke() call.
    await waitFor(() => {
      const call = invokeMock.mock.calls.find((c) => c[0] === "read_name_info");
      expect(call?.[1]).toEqual({ name: "xn--e1adigm" });
    });
    const capsCall = invokeMock.mock.calls.find((c) => c[0] === "get_name_action_capabilities");
    expect(capsCall?.[1]).toMatchObject({ name: "xn--e1adigm" });
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent(".козел.xn--e1adigm");
    expect(screen.getByTestId("location")).toHaveTextContent("/names/xn--e1adigm");
  });

  it("names:focusLookup focuses the lookup input", async () => {
    const { dispatchAction } = await import("../../lib/actionBus");
    invokeMock.mockImplementation(routeInvoke());
    renderNames();

    const input = await screen.findByTestId("names-lookup-input");
    expect(document.activeElement).not.toBe(input);
    act(() => dispatchAction("names:focusLookup"));
    await waitFor(() => expect(document.activeElement).toBe(input));
  });

  it("names:list:next / prev move the selected row and list:open opens it", async () => {
    const { dispatchAction } = await import("../../lib/actionBus");
    invokeMock.mockImplementation(routeInvoke({ names: threeNames(["name1", "name2", "name3"]) }));
    renderNames();

    await screen.findByText(".name1");
    const selectedRow = () =>
      screen.getAllByRole("row").find((r) => r.getAttribute("aria-selected") === "true");

    // Initially no row selected.
    expect(selectedRow()).toBeUndefined();

    act(() => dispatchAction("names:list:next"));
    await waitFor(() => expect(selectedRow()?.textContent).toContain("name1"));
    act(() => dispatchAction("names:list:next"));
    await waitFor(() => expect(selectedRow()?.textContent).toContain("name2"));
    act(() => dispatchAction("names:list:prev"));
    await waitFor(() => expect(selectedRow()?.textContent).toContain("name1"));
    // prev clamps at the first row.
    act(() => dispatchAction("names:list:prev"));
    await waitFor(() => expect(selectedRow()?.textContent).toContain("name1"));

    act(() => dispatchAction("names:list:open"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("read_name_info", { name: "name1" }),
    );
  });

  it("says what the name needs, not which auction phase it is in", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "get_names_action_capabilities") {
        return Promise.resolve([
          {
            name: "wonname",
            phase: "CLOSED",
            taskState: "wonNeedsRegister",
            ownsName: true,
            nameIsRegistered: false,
            transferPending: false,
            redeemableRevealCount: 0,
            redeemableValueDoos: 0,
            hasBidCommitment: false,
            hasBidCoin: false,
            hasRevealCoin: true,
            hasOwnerCoin: true,
            revealTxid: null,
            bidValueDoos: null,
            lockupValueDoos: null,
            myBidCount: 0,
            canOpen: { allowed: false, reason: null },
            canBid: { allowed: false, reason: null },
            canReveal: { allowed: false, reason: null },
            canRedeem: { allowed: false, reason: null },
            canRegister: { allowed: true, reason: null },
            canUpdate: { allowed: false, reason: null },
            canTransfer: { allowed: false, reason: null },
            canFinalize: { allowed: false, reason: null },
            canCancelTransfer: { allowed: false, reason: null },
            canRenew: { allowed: false, reason: null },
            canRevoke: { allowed: false, reason: null },
            nextActionKey: "REGISTER",
            nextActionLabel: "Register Name",
            nextActionReason: null,
            countdownLabel: null,
            countdownBlocks: null,
            countdownHours: null,
          },
        ]);
      }
      return routeInvoke({
        names: [
          {
            name: "wonname",
            state: "CLOSED",
            height: 100,
            renewal: 200,
            owner: { hash: "tx1", index: 0 },
            registered: false,
            stats: null,
          },
        ],
      })(cmd);
    });

    render(<NamesView />, { wrapper: wrapper("/names") });

    expect(await screen.findByText("You won")).toBeInTheDocument();
    expect(screen.getByText("· register it to make it yours")).toBeInTheDocument();
    expect(screen.queryByText("Closed")).not.toBeInTheDocument();
  });

  it("follows the unified table contract", async () => {
    invokeMock.mockImplementation(routeInvoke());
    renderNames();
    await screen.findByText(".example");
    const { assertCanonicalTable } = await import("../../test/canonicalTable");
    assertCanonicalTable(document.querySelector("table") as HTMLTableElement, {
      name: "NamesView",
    });
  });

  it("reuses Needs you's one get_names_action_capabilities call", async () => {
    invokeMock.mockImplementation(routeInvoke());
    renderNames();
    await screen.findByText(".example");
    await waitFor(() =>
      expect(
        invokeMock.mock.calls.filter((c) => c[0] === "get_names_action_capabilities"),
      ).toHaveLength(1),
    );
  });
});
