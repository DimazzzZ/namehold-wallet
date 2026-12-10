import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, cleanup } from "@testing-library/react";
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

const openExternalMock = vi.fn();
vi.mock("../../lib/openExternal", async (orig) => ({
  ...(await orig<typeof import("../../lib/openExternal")>()),
  openExternal: (url: string) => openExternalMock(url),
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
  openExternalMock.mockReset();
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

  it("estimates in dollars what arrives on a chain whose price was read", async () => {
    invokeMock.mockImplementation(route({ rosen_markets: () => MARKETS }));
    renderDialog();
    fill("20000", "binance");
    expect(
      await screen.findByText("≈ $28.43 at the PancakeSwap price, before the pool's slippage"),
    ).toBeInTheDocument();
  });

  it("gives no dollar estimate for a chain with no price, or when prices fail", async () => {
    invokeMock.mockImplementation(route({ rosen_markets: () => MARKETS }));
    renderDialog();
    fill("20000", "ergo");
    await screen.findByText(/You receive ≈ .* HNS on Ergo/);
    expect(screen.queryByText(/≈ \$/)).toBeNull();

    cleanup();
    invokeMock.mockImplementation(
      route({
        rosen_markets: () => {
          throw "Rosen markets down";
        },
      }),
    );
    renderDialog();
    fill("50", "binance");
    await screen.findByText(/You receive ≈ .* HNS on BNB Chain/);
    expect(screen.queryByText(/≈ \$/)).toBeNull();
    expect(screen.getByRole("button", { name: "Review" })).toBeEnabled();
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

  it("explains Rosen in the dialog: third party, guards, minimum, a few hours, no refund, the way back", () => {
    invokeMock.mockImplementation(route());
    renderDialog();
    const note = screen.getByTestId("bridge-help").textContent ?? "";
    expect(note).toMatch(/third-party/i);
    expect(note).toMatch(/6 of 10/);
    expect(note).toMatch(/minimum/i);
    expect(note).toMatch(/a few hours, up to about 5/i);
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
    rosen_markets: () => MARKETS,
    read_names: () => [],
    ...extra,
  });
}

const PAIR_URL = "https://dexscreener.com/bsc/0xaadfb1eccf675a32c1a882ed486f87a52691b713";

/** The card's read as rosen_markets answers it today (fees from the fee box, the PancakeSwap pool). */
const MARKETS = {
  chains: [
    {
      target: "ergo",
      tracked: false,
      networkFee: 40_057_961,
      bridgeFee: 9_531_434_672,
      ratioBp: 0,
      minimum: 10_050_067_330,
      market: null,
      marketError: null,
    },
    {
      target: "cardano",
      tracked: false,
      networkFee: 558_050_250,
      bridgeFee: 9_531_434_672,
      ratioBp: 0,
      minimum: 10_593_959_168,
      market: null,
      marketError: null,
    },
    {
      target: "ethereum",
      tracked: true,
      networkFee: 7_140_145,
      bridgeFee: 9_531_434_672,
      ratioBp: 0,
      minimum: 10_015_503_558,
      market: null,
      marketError: null,
    },
    {
      target: "binance",
      tracked: true,
      networkFee: 10_519_654,
      bridgeFee: 9_531_434_672,
      ratioBp: 0,
      minimum: 10_019_051_043,
      market: { dex: "pancakeswap", pairUrl: PAIR_URL, priceUsd: 0.001422, liquidityUsd: 1053.5 },
      marketError: null,
    },
  ],
  feeError: null,
  hnsUsd: 0.00104916,
  hnsUsdError: null,
};

const rowOf = (chain: string) => screen.getByText(chain, { selector: "td" }).closest("tr")!;

describe("Exchange: the Bridge HNS card", () => {
  it("says what the bridge is for and the three steps", async () => {
    invokeMock.mockImplementation(walletRoute({}));
    render(<BridgeCard />, { wrapper: wrapper() });
    expect(
      screen.getByText("Sell or use HNS on another chain, where it trades on DEXes."),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/^There: swap or hold it with that chain's wallet/),
    ).toBeInTheDocument();
    // The in-app guide, not the manual on GitHub.
    expect(screen.getByRole("link", { name: "How it works" })).toHaveAttribute(
      "href",
      "/help/sell-hns-on-another-chain",
    );
    expect(openExternalMock).not.toHaveBeenCalled();
  });

  it("shows each chain's market, network fee and minimum", async () => {
    invokeMock.mockImplementation(walletRoute({}));
    render(<BridgeCard />, { wrapper: wrapper() });
    await screen.findByTestId("bridge-markets");
    const bnb = rowOf("BNB Chain");
    expect(bnb).toHaveTextContent("PancakeSwap $0.00142");
    expect(bnb).toHaveTextContent("+36% vs HNS · pool $1.1k");
    expect(bnb).toHaveTextContent("10.52 HNS");
    expect(bnb).toHaveTextContent("10,020 HNS");
    expect(rowOf("Ergo")).toHaveTextContent("Price not tracked");
    expect(rowOf("Ethereum")).toHaveTextContent("No DEX price found");
    expect(rowOf("Cardano")).toHaveTextContent("558.05 HNS");
    expect(screen.getByText(/^Bridge fee: 9,531.43 HNS\.$/)).toBeInTheDocument();
    expect(screen.getByText(/HNS: \$0\.00105 \(CoinGecko\)/)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("bridge-market-binance"));
    expect(openExternalMock).toHaveBeenCalledWith(PAIR_URL);
  });

  it("says a price was not read, never zero, and drops the HNS comparison without HNS's price", async () => {
    const chains = MARKETS.chains.map((c) =>
      c.target === "binance"
        ? { ...c, market: null, marketError: "The DEX price could not be read: HTTP 500" }
        : c,
    );
    invokeMock.mockImplementation(
      walletRoute(
        {},
        { rosen_markets: () => ({ ...MARKETS, chains, hnsUsd: null, hnsUsdError: "x" }) },
      ),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    await screen.findByTestId("bridge-markets");
    expect(rowOf("BNB Chain")).toHaveTextContent("Price not read");
    expect(screen.queryByText(/vs HNS/)).toBeNull();
    expect(screen.getByText(/HNS price not read\./)).toBeInTheDocument();
  });

  it("keeps the prices and says why when the fees do not read", async () => {
    const chains = MARKETS.chains.map((c) => ({
      ...c,
      networkFee: null,
      bridgeFee: null,
      ratioBp: null,
      minimum: null,
    }));
    invokeMock.mockImplementation(
      walletRoute(
        {},
        {
          rosen_markets: () => ({
            ...MARKETS,
            chains,
            feeError:
              "Invalid input: node is still syncing (block 1 of 2): try again when it has caught up",
          }),
        },
      ),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    await screen.findByTestId("bridge-markets");
    expect(rowOf("Ergo")).toHaveTextContent("Not read");
    expect(screen.getByTestId("bridge-fee-error")).toHaveTextContent("node is still syncing");
    expect(rowOf("BNB Chain")).toHaveTextContent("PancakeSwap $0.00142");
    expect(screen.queryByText(/^Bridge fee:/)).toBeNull();
  });

  it("opens no pool link that is not DexScreener's", async () => {
    const chains = MARKETS.chains.map((c) =>
      c.market ? { ...c, market: { ...c.market, pairUrl: "https://evil.example/phish" } } : c,
    );
    invokeMock.mockImplementation(
      walletRoute({}, { rosen_markets: () => ({ ...MARKETS, chains }) }),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("bridge-market-binance"));
    expect(openExternalMock).not.toHaveBeenCalled();
  });

  it("reads the fees again for the wallet switched to, not the cached answer of the last one", async () => {
    let profile: Record<string, unknown> = { id: "p0", network: "regtest" };
    invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      walletRoute(profile)(cmd, args),
    );
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter>
          <BridgeCard />
        </MemoryRouter>
      </QueryClientProvider>,
    );
    await screen.findByTestId("bridge-markets");
    const before = calls("rosen_markets").length;
    profile = { id: "p1" };
    await queryClient.invalidateQueries({ queryKey: ["wallet"] });
    await waitFor(() => expect(calls("rosen_markets").length).toBeGreaterThan(before));
  });

  it("lists the bridge fee per chain when chains differ", async () => {
    const chains = MARKETS.chains.map((c) =>
      c.target === "cardano" ? { ...c, bridgeFee: 12_000_000_000 } : c,
    );
    invokeMock.mockImplementation(
      walletRoute({}, { rosen_markets: () => ({ ...MARKETS, chains }) }),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    expect(
      await screen.findByText(
        "Bridge fee: Ergo 9,531.43 HNS, Cardano 12,000 HNS, Ethereum 9,531.43 HNS, BNB Chain 9,531.43 HNS.",
      ),
    ).toBeInTheDocument();
  });

  it("names the ratio when the bridge fee has one", async () => {
    const chains = MARKETS.chains.map((c) => ({ ...c, ratioBp: 50 }));
    invokeMock.mockImplementation(
      walletRoute({}, { rosen_markets: () => ({ ...MARKETS, chains }) }),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    expect(
      await screen.findByText(
        "Bridge fee: 9,531.43 HNS or 0.5% of the amount, whichever is larger.",
      ),
    ).toBeInTheDocument();
  });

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

  it.each([
    [
      "a regtest wallet",
      { network: "regtest" },
      "Rosen bridges only mainnet HNS: switch to a mainnet wallet.",
    ],
    [
      "a Ledger wallet",
      { kind: "ledger_hardware" },
      "Bridging works only from a recovery-phrase wallet for now.",
    ],
  ])("shows %s its refusal alone, not the fees it cannot read", async (_, profile, backend) => {
    // Regression (QA 2026-12-09): on regtest the card said "Fees not read:
    // Invalid input: Rosen bridges only mainnet HNS…" under its own refusal.
    const chains = MARKETS.chains.map((c) => ({
      ...c,
      networkFee: null,
      bridgeFee: null,
      minimum: null,
    }));
    invokeMock.mockImplementation(
      walletRoute(profile, {
        rosen_markets: () => ({ ...MARKETS, chains, feeError: `Invalid input: ${backend}` }),
      }),
    );
    render(<BridgeCard />, { wrapper: wrapper() });
    await screen.findByTestId("bridge-markets");
    await waitFor(() =>
      expect(screen.getByTestId("exchange-bridge")).toHaveAttribute(
        "data-refusal",
        BRIDGE_WALLET_ONLY,
      ),
    );
    expect(screen.queryByTestId("bridge-fee-error")).toBeNull();
    expect(screen.queryByText(/Invalid input/)).toBeNull();
    expect(rowOf("Ergo")).not.toHaveTextContent("Not read");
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
