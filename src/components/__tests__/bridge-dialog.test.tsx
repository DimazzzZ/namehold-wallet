import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import type { ReactNode } from "react";

// Bridge HNS: the quote the user reads before locking HNS with no refund, the
// draft's fate (sent through useDraftRunner, abandoned on Cancel), the Bridge
// HNS card's gate on the Exchange page, and Send's inline refusal of Rosen's
// lock address.

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));

import { BridgeDialog } from "../BridgeDialog";
import { WalletView } from "../WalletView";
import { BridgeCard, BRIDGE_NO_COINS, BRIDGE_WALLET_ONLY } from "../exchange/BridgeCard";

const HNS = 1_000_000;
const ETH_ADDRESS = "0x52908400098527886E0F7030069857D2E4169EE7";
const LOCK = "hs1qp5ql5wjkq0wtxnhxugurnxjzwm2l8fnzfsc59e";
const NODE_TXID = "ab".repeat(32);
const LOCK_REFUSAL =
  "This is Rosen Bridge's address. A plain send there cannot be bridged and would likely be lost. Use Bridge HNS on the Exchange page.";

type Handler = (args: Record<string, unknown>) => unknown;

function quoteFor(args: Record<string, unknown>) {
  const amount = args.valueDoos as number;
  return {
    target: args.target,
    amount,
    bridgeFee: 2 * HNS,
    networkFee: 3 * HNS,
    worstBridgeFee: 2 * HNS,
    worstNetworkFee: 3 * HNS,
    minimum: 10 * HNS,
    receive: Math.max(0, amount - 5 * HNS),
  };
}

const bridgeDraft = {
  id: "bridge-1",
  walletProfileId: "p1",
  action: "rosen_bridge",
  status: "draft",
  summary: {
    action: "rosen_bridge",
    sendTotalDoos: 50 * HNS + 4004,
    feeDoos: 2_000,
    changeDoos: 0,
    inputTotalDoos: 60 * HNS,
    numInputs: 1,
    recipientAddress: LOCK,
    txid: null,
    warnings: [],
  },
  errorMessage: null,
  txid: null,
  confirmationHeight: null,
  createdAt: "2026-12-05",
  purchaseLostReason: null,
};

function route(extra: Record<string, Handler> = {}) {
  const handlers: Record<string, Handler> = {
    rosen_bridge_quote: quoteFor,
    build_bridge_hns_draft: () => bridgeDraft,
    delete_tx_draft: () => null,
    sign_tx_draft: () => ({ ...bridgeDraft, status: "signed" }),
    broadcast_tx_draft: () => ({ draftId: "bridge-1", txid: NODE_TXID, status: "broadcasted" }),
    ...extra,
  };
  return (cmd: string, args: Record<string, unknown> = {}) => {
    const h = handlers[cmd];
    if (!h) return Promise.resolve(null);
    try {
      return Promise.resolve(h(args));
    } catch (e) {
      return Promise.reject(e);
    }
  };
}

function wrapper() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={["/wallet"]}>{children}</MemoryRouter>
      </QueryClientProvider>
    );
  };
}

const calls = (cmd: string) => invokeMock.mock.calls.filter((c) => c[0] === cmd);

function renderDialog(onClose = vi.fn()) {
  render(<BridgeDialog onClose={onClose} profileId="p1" unlocked spendable={100 * HNS} />, {
    wrapper: wrapper(),
  });
  return onClose;
}

function fill(amount: string, chain = "ethereum") {
  fireEvent.change(screen.getByLabelText("To chain"), { target: { value: chain } });
  fireEvent.change(screen.getByLabelText("Address on that chain"), {
    target: { value: ETH_ADDRESS },
  });
  fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: amount } });
}

beforeEach(() => {
  invokeMock.mockReset();
});

describe("BridgeDialog", () => {
  it("lists the four chains Rosen bridges HNS to", () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    const options = Array.from(
      (screen.getByLabelText("To chain") as HTMLSelectElement).options,
    ).map((o) => [o.value, o.textContent]);
    expect(options).toEqual([
      ["ergo", "Ergo"],
      ["cardano", "Cardano"],
      ["ethereum", "Ethereum"],
      ["binance", "BNB Chain"],
    ]);
  });

  it("shows the minimum, both fees and what arrives, from the quote", async () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    fill("50");

    expect(await screen.findByText(/You receive ≈ 45(\.0+)? HNS on Ethereum/)).toBeInTheDocument();
    const quote = screen.getByTestId("bridge-quote");
    expect(quote).toHaveTextContent(/Minimum\s*10(\.0+)? HNS/);
    expect(quote).toHaveTextContent(/Bridge fee\s*2(\.0+)? HNS/);
    expect(quote).toHaveTextContent(/Network fee on Ethereum\s*3(\.0+)? HNS/);
    const quotes = calls("rosen_bridge_quote");
    const last = quotes[quotes.length - 1]!;
    expect(last[1]).toEqual({ target: "ethereum", valueDoos: 50 * HNS });
    expect(screen.getByRole("button", { name: "Review" })).toBeEnabled();
  });

  it("says the bridge may charge up to the worst fees when they exceed the declared ones", async () => {
    invokeMock.mockImplementation(
      route({
        rosen_bridge_quote: (args) => ({
          ...quoteFor(args),
          worstBridgeFee: 4 * HNS,
          worstNetworkFee: 6 * HNS,
        }),
      }),
    );
    renderDialog();
    fill("50");

    expect(await screen.findByTestId("bridge-worst-fees")).toHaveTextContent(
      /may charge up to 10(\.0+)? HNS in fees/,
    );
    // The declared fees and what arrives stay as the payload says.
    const quote = screen.getByTestId("bridge-quote");
    expect(quote).toHaveTextContent(/Bridge fee\s*2(\.0+)? HNS/);
    expect(quote).toHaveTextContent(/You receive ≈ 45(\.0+)? HNS/);
  });

  it("shows no worst-fee note when the worst fees are the declared ones", async () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    fill("50");
    await screen.findByText(/You receive ≈/);
    expect(screen.queryByTestId("bridge-worst-fees")).toBeNull();
  });

  it("disables Review below the minimum and says what the minimum is", async () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    fill("5");

    expect(await screen.findByTestId("bridge-reason")).toHaveTextContent(
      /Rosen bridges at least 10(\.0+)? HNS/,
    );
    expect(screen.getByRole("button", { name: "Review" })).toBeDisabled();
  });

  it("shows the backend's refusal when the quote fails and disables Review", async () => {
    invokeMock.mockImplementation(
      route({
        rosen_bridge_quote: () => {
          throw "Rosen's fee could not be read: the fee box is missing";
        },
      }),
    );
    renderDialog();
    fill("50");

    expect(await screen.findByTestId("bridge-quote-error")).toHaveTextContent(
      "Rosen's fee could not be read: the fee box is missing",
    );
    expect(screen.getByRole("button", { name: "Review" })).toBeDisabled();
  });

  it("keeps Review disabled when a fresh read of the quote fails, even with an older quote cached", async () => {
    let reads50 = 0;
    invokeMock.mockImplementation(
      route({
        rosen_bridge_quote: (args) => {
          if (args.valueDoos === 50 * HNS && ++reads50 > 1) {
            throw "Rosen's fee could not be read: HTTP 500";
          }
          return quoteFor(args);
        },
      }),
    );
    renderDialog();
    fill("50");
    await screen.findByText(/You receive ≈ 45/);
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "60" } });
    await screen.findByText(/You receive ≈ 55/);
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "50" } });

    expect(await screen.findByTestId("bridge-quote-error")).toHaveTextContent("HTTP 500");
    expect(screen.getByRole("button", { name: "Review" })).toBeDisabled();
  });

  it("explains Rosen in the dialog: third party, guards, minimum, an hour, no refund, the way back", () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    const note = screen.getByTestId("bridge-help").textContent ?? "";
    expect(note).toMatch(/third-party/i);
    expect(note).toMatch(/6 of 10/);
    expect(note).toMatch(/minimum/i);
    expect(note).toMatch(/about an hour/i);
    expect(note).toMatch(/no refund/i);
    expect(note).toMatch(/back to HNS/i);
    expect(note).toMatch(/charge more if Rosen changes its fee/i);
  });

  it("Review builds the draft, and Sign & Broadcast sends it through the draft runner", async () => {
    invokeMock.mockImplementation(route());
    const onClose = renderDialog();
    fill("50");
    await screen.findByText(/You receive ≈/);

    fireEvent.click(screen.getByRole("button", { name: "Review" }));
    await screen.findByRole("button", { name: "Sign & Broadcast" });
    expect(calls("build_bridge_hns_draft")[0]![1]).toEqual({
      target: "ethereum",
      toAddress: ETH_ADDRESS,
      valueDoos: 50 * HNS,
      feeRate: null,
    });
    expect(screen.getByTestId("bridge-review")).toHaveTextContent(ETH_ADDRESS);
    // What arrives is shown by the secure window, from what was built, not
    // from the quote read before the build.
    expect(screen.getByTestId("bridge-review")).not.toHaveTextContent(/You receive/);

    fireEvent.click(screen.getByRole("button", { name: "Sign & Broadcast" }));
    await waitFor(() => expect(calls("broadcast_tx_draft")).toHaveLength(1));
    expect(calls("sign_tx_draft")[0]![1]).toEqual({ draftId: "bridge-1" });
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(calls("delete_tx_draft")).toHaveLength(0);
  });

  it("Cancel on the review abandons the built draft", async () => {
    invokeMock.mockImplementation(route());
    const onClose = renderDialog();
    fill("50");
    await screen.findByText(/You receive ≈/);
    fireEvent.click(screen.getByRole("button", { name: "Review" }));
    await screen.findByRole("button", { name: "Sign & Broadcast" });

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(calls("delete_tx_draft")).toHaveLength(1));
    expect(calls("delete_tx_draft")[0]![1]).toEqual({ draftId: "bridge-1" });
    expect(onClose).toHaveBeenCalled();
  });

  it("shows a build refusal inline and stays on the form", async () => {
    invokeMock.mockImplementation(
      route({
        build_bridge_hns_draft: () => {
          throw "Invalid input: This is not an Ethereum address.";
        },
      }),
    );
    renderDialog();
    fill("50");
    await screen.findByText(/You receive ≈/);
    fireEvent.click(screen.getByRole("button", { name: "Review" }));

    expect(await screen.findByTestId("bridge-error")).toHaveTextContent(
      "This is not an Ethereum address.",
    );
    expect(screen.getByRole("button", { name: "Review" })).toBeInTheDocument();
  });
});

// ── Wallet page: the button's gate, and Send's inline refusal ──────────────

const baseProfile = {
  id: "p1",
  label: "Primary",
  kind: "mnemonic_hot",
  network: "mainnet",
  accountXpub: "xpubFAKE",
  accountIndex: 0,
  receiveDepth: 20,
  changeDepth: 20,
  receiveAddress: "hs1qexample",
  lastSyncedHeight: 10,
  lastSyncedAt: null,
  watchOnly: false,
  hasPassphrase: true,
  active: true,
};

function walletRoute(profile: Record<string, unknown>, extra: Record<string, Handler> = {}) {
  return route({
    list_wallet_profiles: () => [{ ...baseProfile, ...profile }],
    get_signer_session: () => ({
      walletProfileId: "p1",
      unlocked: true,
      unlockedUntilEpochMs: Date.now() + 60_000,
    }),
    get_write_capability: () => ({
      signerUnlocked: true,
      broadcasterAvailable: true,
      canWrite: true,
      reason: null,
    }),
    get_wallet_balances: () => ({
      liquidDoos: 100 * HNS,
      nameControlDoos: 0,
      nameLockupDoos: 0,
      immatureDoos: 0,
      immatureInBlocks: null,
      totalDoos: 100 * HNS,
    }),
    list_tx_drafts: () => [],
    read_names: () => [],
    ...extra,
  });
}

describe("Exchange: the Bridge HNS card", () => {
  it("opens the bridge from a mainnet recovery-phrase wallet", async () => {
    invokeMock.mockImplementation(walletRoute({}));
    render(<BridgeCard />, { wrapper: wrapper() });
    const button = await screen.findByTestId("exchange-bridge");
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.click(button);
    expect(await screen.findByLabelText("To chain")).toBeInTheDocument();
  });

  it.each([
    ["a regtest wallet", { network: "regtest" }],
    ["a Ledger wallet", { kind: "ledger_hardware" }],
    ["a watch-only wallet", { kind: "watch_only_xpub", watchOnly: true }],
  ])("refuses %s and says why", async (_, profile) => {
    invokeMock.mockImplementation(walletRoute(profile));
    render(<BridgeCard />, { wrapper: wrapper() });
    const button = await screen.findByTestId("exchange-bridge");
    await waitFor(() => expect(button).toHaveAttribute("data-refusal", BRIDGE_WALLET_ONLY));
    expect(button).toBeDisabled();
  });

  it("refuses like Send while the wallet cannot write", async () => {
    invokeMock.mockImplementation(
      walletRoute(
        {},
        {
          get_write_capability: () => ({
            signerUnlocked: false,
            broadcasterAvailable: true,
            canWrite: false,
            reason: "Unlock to send.",
          }),
        },
      ),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    const button = await screen.findByTestId("exchange-bridge");
    await waitFor(() => expect(button).toHaveAttribute("data-refusal", "Unlock to send."));
    expect(button).toBeDisabled();
  });

  it("refuses a wallet with no spendable HNS", async () => {
    invokeMock.mockImplementation(
      walletRoute(
        {},
        {
          get_wallet_balances: () => ({
            liquidDoos: 0,
            nameControlDoos: 0,
            nameLockupDoos: 0,
            immatureDoos: 0,
            immatureInBlocks: null,
            totalDoos: 0,
          }),
        },
      ),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    const button = await screen.findByTestId("exchange-bridge");
    await waitFor(() => expect(button).toHaveAttribute("data-refusal", BRIDGE_NO_COINS));
  });
});

describe("WalletView: Send and Rosen", () => {
  it("has no Bridge HNS button: the bridge lives on the Exchange page", async () => {
    invokeMock.mockImplementation(walletRoute({}));
    render(<WalletView />, { wrapper: wrapper() });
    await screen.findByTestId("wallet-send");
    expect(screen.queryByText(/Bridge HNS/)).toBeNull();
  });

  it("Send to Rosen's lock address shows the backend's refusal inline", async () => {
    invokeMock.mockImplementation(
      walletRoute(
        {},
        {
          build_send_hns_draft: () => {
            throw `Invalid input: ${LOCK_REFUSAL}`;
          },
        },
      ),
    );
    render(<WalletView />, { wrapper: wrapper() });
    const send = await screen.findByTestId("wallet-send");
    await waitFor(() => expect(send).toBeEnabled());
    fireEvent.click(send);
    fireEvent.change(screen.getByLabelText("Destination Address"), { target: { value: LOCK } });
    fireEvent.change(screen.getByLabelText("Amount (HNS)"), { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "Review" }));

    expect(await screen.findByTestId("send-build-error")).toHaveTextContent(LOCK_REFUSAL);
    expect(screen.getByRole("button", { name: "Review" })).toBeInTheDocument();
  });
});
