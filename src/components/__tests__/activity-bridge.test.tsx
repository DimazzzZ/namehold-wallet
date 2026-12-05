import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";

// A sent bridge's Activity row: it keeps its bridge label once the chain row
// is seen, reads Rosen's status for it, and links to Rosen's page.

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
const openExternalMock = vi.fn();
vi.mock("../../lib/openExternal", async (orig) => ({
  ...(await orig<typeof import("../../lib/openExternal")>()),
  openExternal: (url: string) => openExternalMock(url),
}));

import { mergeActivity, type MergedRow } from "../../lib/activity";
import { WhatCell } from "../activity/cells";
import type { TxDraftSummary } from "../../types";

const TXID = "cd".repeat(32);
const ROSEN_URL = "https://app.rosen.tech/events/abc";

const draft = {
  id: "bridge-1",
  walletProfileId: "p1",
  action: "rosen_bridge",
  status: "confirmed",
  summary: {
    action: "rosen_bridge",
    sendTotalDoos: 50_004_004,
    feeDoos: 2_000,
    changeDoos: 0,
    inputTotalDoos: 60_000_000,
    numInputs: 1,
    recipientAddress: "hs1qlock",
    txid: TXID,
    warnings: [],
  },
  errorMessage: null,
  txid: TXID,
  confirmationHeight: 100,
  createdAt: "2026-12-05",
  purchaseLostReason: null,
} as unknown as TxDraftSummary;

const chainRow = {
  txid: TXID,
  action: "send",
  name: null,
  nameHash: null,
  valueDoos: -50_006_004,
  nameValueDoos: null,
  direction: "send",
  height: 100,
  time: 1_765_000_000,
  confirmed: true,
  counterparty: null,
};

function bridgeRow(over: Partial<MergedRow> = {}): MergedRow {
  return { ...mergeActivity([chainRow], [draft])[0]!, ...over };
}

function renderRow(row: MergedRow) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const Wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
  render(<WhatCell row={row} onNameClick={vi.fn()} />, { wrapper: Wrapper });
}

function status(value: unknown) {
  invokeMock.mockImplementation((cmd: string) =>
    Promise.resolve(cmd === "rosen_bridge_status" ? value : null),
  );
}

beforeEach(() => {
  invokeMock.mockReset();
  openExternalMock.mockReset();
});

describe("Activity: a Rosen bridge row", () => {
  it("keeps the bridge action once the chain row of the same tx is seen", () => {
    expect(bridgeRow().action).toBe("rosen_bridge");
  });

  it.each(["PENDING", "COMPLETED"])(
    "shows 'Bridging to Ethereum · %s' and links to Rosen",
    async (s) => {
      status({ status: s, toChain: "ethereum", paymentTxId: null, url: ROSEN_URL });
      renderRow(bridgeRow());

      const link = await screen.findByTestId("activity-bridge-status");
      expect(link).toHaveTextContent(`Bridging to Ethereum · ${s}`);
      expect(invokeMock).toHaveBeenCalledWith("rosen_bridge_status", { draftId: "bridge-1" });
      fireEvent.click(link);
      expect(openExternalMock).toHaveBeenCalledWith(ROSEN_URL);
    },
  );

  it("names BNB Chain by its label", async () => {
    status({ status: "PENDING", toChain: "binance", paymentTxId: null, url: ROSEN_URL });
    renderRow(bridgeRow());
    expect(await screen.findByTestId("activity-bridge-status")).toHaveTextContent(
      "Bridging to BNB Chain · PENDING",
    );
  });

  it("says it waits for Rosen while Rosen has not seen the transaction", async () => {
    status(null);
    renderRow(bridgeRow());
    expect(await screen.findByText("Bridging HNS · waiting for Rosen")).toBeInTheDocument();
    expect(screen.queryByTestId("activity-bridge-status")).toBeNull();
  });

  it("says Rosen could not be read rather than that it waits", async () => {
    invokeMock.mockImplementation(() => Promise.reject("Rosen's events could not be read"));
    renderRow(bridgeRow());
    expect(await screen.findByText("Bridging HNS · Rosen could not be read")).toBeInTheDocument();
  });

  it("does not ask Rosen about a bridge that was never sent", () => {
    status(null);
    renderRow(bridgeRow({ status: "draft", confirmed: false }));
    expect(invokeMock).not.toHaveBeenCalledWith("rosen_bridge_status", expect.anything());
  });
});
