import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook, waitFor, act } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";

const invokeMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));

import {
  isDomainTransferDone,
  namebaseStatus,
  useClearNamebaseHistory,
  useConnectNamebase,
  useDisconnectNamebase,
  useImportFromNamebase,
  useImportNamebaseHistoryFile,
  useImportNamebaseHistoryLive,
  useNamebaseDomains,
  useNamebaseDomainWithdrawals,
  useNamebaseHistory,
  useNamebaseHistorySummary,
  useNamebaseRenewals,
  useNamebaseStakedDomains,
  useNamebaseStatus,
  useNamebaseWithdrawals,
  useTransferNamebaseDomain,
  useWithdrawHns,
} from "../namebase";

function setup() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const invalidate = vi.spyOn(qc, "invalidateQueries");
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
  return { qc, invalidate, wrapper };
}

function invalidatedKeys(invalidate: ReturnType<typeof setup>["invalidate"]) {
  return invalidate.mock.calls.map((c) => (c[0] as { queryKey: unknown[] }).queryKey);
}

beforeEach(() => invokeMock.mockReset());

describe("namebaseStatus", () => {
  it.each([
    ["", "—", "default"],
    ["finalize_completed", "Completed", "success"],
    ["transfer_completed", "Transfer sent — finalizing", "info"],
    ["completed", "Completed", "success"],
    ["COMPLETE", "Completed", "success"],
    ["transfer_pending", "Transfer Pending", "info"],
    ["in progress", "In Progress", "info"],
    ["processing", "Processing", "info"],
    ["waiting_for_review", "Waiting For Review", "info"],
    ["failed", "Failed", "error"],
    ["cancelled", "Cancelled", "error"],
    ["internal_error", "Internal Error", "error"],
    ["rejected", "Rejected", "error"],
    ["on_hold", "On Hold", "default"],
  ])("maps %j to %j (%s)", (status, label, tone) => {
    expect(namebaseStatus(status)).toEqual({ label, tone });
  });

  it("treats a missing status as empty", () => {
    expect(namebaseStatus(undefined as unknown as string)).toEqual({
      label: "—",
      tone: "default",
    });
  });
});

describe("isDomainTransferDone", () => {
  it("is true only for a finalized transfer, in any case", () => {
    expect(isDomainTransferDone("FINALIZE_COMPLETED")).toBe(true);
    expect(isDomainTransferDone("transfer_completed")).toBe(false);
    expect(isDomainTransferDone(undefined as unknown as string)).toBe(false);
  });
});

describe("list queries unwrap either a bare array or the wrapped shape", () => {
  it("domain withdrawals: wrapped, bare and empty", async () => {
    const w = { id: "1", domain: "a", status: "transfer_pending" };
    const { wrapper } = setup();

    invokeMock.mockResolvedValueOnce({ withdrawals: [w] });
    const a = renderHook(() => useNamebaseDomainWithdrawals(), { wrapper });
    await waitFor(() => expect(a.result.current.data).toEqual([w]));
    expect(invokeMock).toHaveBeenCalledWith("fetch_namebase_domain_withdrawals", undefined);

    invokeMock.mockResolvedValueOnce([w]);
    const b = renderHook(() => useNamebaseDomainWithdrawals(), { wrapper: setup().wrapper });
    await waitFor(() => expect(b.result.current.data).toEqual([w]));

    invokeMock.mockResolvedValueOnce(null);
    const c = renderHook(() => useNamebaseDomainWithdrawals(), { wrapper: setup().wrapper });
    await waitFor(() => expect(c.result.current.data).toEqual([]));
  });

  it("currency withdrawals: wrapped, bare and empty", async () => {
    const w = { id: "1", currency: "HNS", amount: "100", status: "pending" };

    invokeMock.mockResolvedValueOnce({ withdrawals: [w] });
    const a = renderHook(() => useNamebaseWithdrawals(), { wrapper: setup().wrapper });
    await waitFor(() => expect(a.result.current.data).toEqual([w]));
    expect(invokeMock).toHaveBeenCalledWith("fetch_namebase_withdrawals", undefined);

    invokeMock.mockResolvedValueOnce([w]);
    const b = renderHook(() => useNamebaseWithdrawals(), { wrapper: setup().wrapper });
    await waitFor(() => expect(b.result.current.data).toEqual([w]));

    invokeMock.mockResolvedValueOnce({});
    const c = renderHook(() => useNamebaseWithdrawals(), { wrapper: setup().wrapper });
    await waitFor(() => expect(c.result.current.data).toEqual([]));
  });
});

describe("useNamebaseRenewals", () => {
  it("does not fetch while disabled", () => {
    renderHook(() => useNamebaseRenewals(false), { wrapper: setup().wrapper });
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("sorts the wrapped list soonest first, missing dates first", async () => {
    invokeMock.mockResolvedValueOnce({
      expiring: [
        { domain: "late", expire_block: 3, estimated_date: "2027-01-01T00:00:00Z" },
        { domain: "nodate", expire_block: 9, estimated_date: undefined },
        { domain: "soon", expire_block: 1, estimated_date: "2026-12-01T00:00:00Z" },
      ],
    });
    const { result } = renderHook(() => useNamebaseRenewals(true), { wrapper: setup().wrapper });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data!.map((r) => r.domain)).toEqual(["nodate", "soon", "late"]);
  });

  it("accepts a bare array and an empty reply", async () => {
    const r = { domain: "a", expire_block: 1, estimated_date: "2026-12-01T00:00:00Z" };
    invokeMock.mockResolvedValueOnce([r]);
    const a = renderHook(() => useNamebaseRenewals(true), { wrapper: setup().wrapper });
    await waitFor(() => expect(a.result.current.data).toEqual([r]));

    invokeMock.mockResolvedValueOnce(null);
    const b = renderHook(() => useNamebaseRenewals(true), { wrapper: setup().wrapper });
    await waitFor(() => expect(b.result.current.data).toEqual([]));
  });
});

describe("useNamebaseStatus keep-alive", () => {
  it("polls every ten minutes while connected", async () => {
    invokeMock.mockResolvedValue({ connected: true, has_cookie: true });
    const { qc, wrapper } = setup();
    const { result } = renderHook(() => useNamebaseStatus(), { wrapper });
    await waitFor(() => expect(result.current.data?.connected).toBe(true));
    const query = qc.getQueryCache().find({ queryKey: ["namebase", "status"] })!;
    const interval = (query.options as { refetchInterval: (q: unknown) => unknown })
      .refetchInterval;
    expect(interval(query)).toBe(600_000);
  });

  it("stops polling once disconnected", async () => {
    invokeMock.mockResolvedValue({ connected: false, has_cookie: false });
    const { qc, wrapper } = setup();
    const { result } = renderHook(() => useNamebaseStatus(), { wrapper });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    const query = qc.getQueryCache().find({ queryKey: ["namebase", "status"] })!;
    const interval = (query.options as { refetchInterval: (q: unknown) => unknown })
      .refetchInterval;
    expect(interval(query)).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("get_namebase_status", undefined);
  });
});

describe("domain lists", () => {
  it("fetch domains and staked domains only when enabled", async () => {
    invokeMock.mockImplementation((cmd: string) =>
      Promise.resolve(
        cmd === "fetch_namebase_domains"
          ? { domains: [{ name: "a" }] }
          : { stakedDomains: [{ name: "s" }] },
      ),
    );
    renderHook(() => useNamebaseDomains(false), { wrapper: setup().wrapper });
    renderHook(() => useNamebaseStakedDomains(false), { wrapper: setup().wrapper });
    expect(invokeMock).not.toHaveBeenCalled();

    const d = renderHook(() => useNamebaseDomains(true), { wrapper: setup().wrapper });
    const s = renderHook(() => useNamebaseStakedDomains(true), { wrapper: setup().wrapper });
    await waitFor(() => expect(d.result.current.data).toEqual({ domains: [{ name: "a" }] }));
    await waitFor(() => expect(s.result.current.data).toEqual({ stakedDomains: [{ name: "s" }] }));
  });
});

describe("history queries", () => {
  it("passes the filters and falls back to an empty list", async () => {
    invokeMock.mockResolvedValueOnce(null);
    const { result } = renderHook(
      () => useNamebaseHistory({ name: "alpha", family: "auctions", search: "al" }),
      { wrapper: setup().wrapper },
    );
    await waitFor(() => expect(result.current.data).toEqual([]));
    expect(invokeMock).toHaveBeenCalledWith("get_namebase_history", {
      name: "alpha",
      family: "auctions",
      search: "al",
    });
  });

  it("does not ask the backend while disabled", async () => {
    const { result } = renderHook(() => useNamebaseHistory(undefined, { enabled: false }), {
      wrapper: setup().wrapper,
    });
    await waitFor(() => expect(result.current.fetchStatus).toBe("idle"));
    expect(result.current.data).toBeUndefined();
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("returns the rows it gets", async () => {
    invokeMock.mockResolvedValueOnce([{ id: 1 }]);
    const { result } = renderHook(() => useNamebaseHistory(), { wrapper: setup().wrapper });
    await waitFor(() => expect(result.current.data).toEqual([{ id: 1 }]));
  });

  it("summary falls back to zeros when the backend has nothing", async () => {
    invokeMock.mockResolvedValueOnce(null);
    const { result } = renderHook(() => useNamebaseHistorySummary(), {
      wrapper: setup().wrapper,
    });
    await waitFor(() =>
      expect(result.current.data).toEqual({
        eventCount: 0,
        nameCount: 0,
        totalFeeDoos: 0,
        totalUsdCents: 0,
        earliest: null,
        latest: null,
      }),
    );
  });

  it("summary returns the backend aggregates", async () => {
    const s = { eventCount: 1, nameCount: 1, totalFeeDoos: 5, totalUsdCents: 0 };
    invokeMock.mockResolvedValueOnce(s);
    const { result } = renderHook(() => useNamebaseHistorySummary(), {
      wrapper: setup().wrapper,
    });
    await waitFor(() => expect(result.current.data).toEqual(s));
  });
});

describe("mutations call their command and invalidate the right caches", () => {
  it("connect trims the cookie", async () => {
    invokeMock.mockResolvedValue(null);
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useConnectNamebase(), { wrapper });
    await act(() => result.current.mutateAsync("  abc  "));
    expect(invokeMock).toHaveBeenCalledWith("connect_namebase", { cookie: "abc" });
    expect(invalidatedKeys(invalidate)).toEqual([["namebase"], ["sync"]]);
  });

  it("disconnect", async () => {
    invokeMock.mockResolvedValue(null);
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useDisconnectNamebase(), { wrapper });
    await act(() => result.current.mutateAsync());
    expect(invokeMock).toHaveBeenCalledWith("disconnect_namebase", undefined);
    expect(invalidatedKeys(invalidate)).toEqual([["namebase"], ["sync"]]);
  });

  it("import from Namebase", async () => {
    invokeMock.mockResolvedValue({ imported: 2, staked_count: 0, staked_imported: 0 });
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useImportFromNamebase(), { wrapper });
    let res: unknown;
    await act(async () => {
      res = await result.current.mutateAsync();
    });
    expect(res).toEqual({ imported: 2, staked_count: 0, staked_imported: 0 });
    expect(invokeMock).toHaveBeenCalledWith("import_from_namebase", undefined);
    expect(invalidatedKeys(invalidate)).toEqual([
      ["assets"],
      ["dashboard"],
      ["overview"],
      ["sync"],
    ]);
  });

  it("transfer a domain", async () => {
    invokeMock.mockResolvedValue(null);
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useTransferNamebaseDomain(), { wrapper });
    await act(() => result.current.mutateAsync({ name: "alpha", address: "hs1qxyz" }));
    expect(invokeMock).toHaveBeenCalledWith("namebase_transfer_domain", {
      name: "alpha",
      address: "hs1qxyz",
    });
    expect(invalidatedKeys(invalidate)).toEqual([["namebase"], ["assets"]]);
  });

  it("withdraw HNS", async () => {
    invokeMock.mockResolvedValue(null);
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useWithdrawHns(), { wrapper });
    await act(() => result.current.mutateAsync({ address: "hs1qxyz", amount: "1000000" }));
    expect(invokeMock).toHaveBeenCalledWith("namebase_withdraw_hns", {
      address: "hs1qxyz",
      amount: "1000000",
    });
    expect(invalidatedKeys(invalidate)).toEqual([["namebase"], ["namebase-withdrawals"]]);
  });

  it("does not invalidate when a mutation fails", async () => {
    invokeMock.mockImplementation((cmd?: string) =>
      cmd === "namebase_withdraw_hns" ? Promise.reject("denied") : Promise.resolve(undefined),
    );
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(() => useWithdrawHns(), { wrapper });
    act(() => result.current.mutate({ address: "a", amount: "1" }));
    await waitFor(() => expect(result.current.isError).toBe(true));
    expect(result.current.error).toBe("denied");
    expect(invalidate).not.toHaveBeenCalled();
  });

  it.each([
    [
      "file import",
      () => useImportNamebaseHistoryFile(),
      "/tmp/h.csv",
      ["import_namebase_history_from_file", { path: "/tmp/h.csv" }],
    ],
    [
      "live import",
      () => useImportNamebaseHistoryLive(),
      undefined,
      ["import_namebase_history_live", undefined],
    ],
    ["clear", () => useClearNamebaseHistory(), undefined, ["clear_namebase_history", undefined]],
  ] as const)("history %s refreshes the history caches", async (_n, hook, arg, call) => {
    invokeMock.mockResolvedValue({ inserted: 0, updated: 0, total: 0 });
    const { wrapper, invalidate } = setup();
    const { result } = renderHook(hook as () => { mutateAsync: (a?: string) => Promise<unknown> }, {
      wrapper,
    });
    await act(() => result.current.mutateAsync(arg));
    expect(invokeMock).toHaveBeenCalledWith(...call);
    expect(invalidatedKeys(invalidate)).toEqual([
      ["namebase-history"],
      ["namebase-history-summary"],
    ]);
  });
});
