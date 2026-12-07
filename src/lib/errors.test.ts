import { describe, it, expect } from "vitest";
import { mapError } from "./errors";

describe("mapError (non-custodial)", () => {
  it("maps explorer rate-limit (403 / forbidden) to a busy hint", () => {
    expect(mapError("HNSFans txs lookup failed for hs1q…: status 403 Forbidden")).toMatch(
      /rate-limited/i,
    );
  });

  it("maps explorer/network unreachable to an explorer hint", () => {
    expect(mapError("HNSFans is unreachable at https://api.hnsfans.com")).toMatch(
      /reach the explorer/i,
    );
  });

  it("maps a locked signer to an Unlock hint", () => {
    expect(mapError("Wallet locked")).toMatch(/signer is locked/i);
    expect(mapError("wallet is locked")).toMatch(/signer is locked/i);
  });

  it("maps insufficient funds", () => {
    expect(mapError("insufficient funds")).toContain("Insufficient HNS");
  });

  it("does NOT mention a 'wallet ID' (legacy custodial copy is gone)", () => {
    // A bare 404/"not found" must fall through to the plain message, never the
    // old "Wallet or endpoint not found. Check wallet ID in settings."
    const msg = mapError("status 404 Not Found");
    expect(msg.toLowerCase()).not.toContain("wallet id");
  });

  it("strips technical prefixes", () => {
    const result = mapError("Error invoking remote method 'discover_owned_names': some error");
    expect(result).toBe("some error");
  });

  it("leaves the reason of an hsd older than 7.0 as it is, not the address-index hint", () => {
    const sync =
      "the node's coins were not synced: Node RPC error: this hsd node does not report its indexes (hsd older than 7.0): update hsd to 7.0 or newer";
    expect(mapError(sync)).toContain("hsd older than 7.0");
    expect(mapError(sync)).not.toMatch(/address-indexed/);
    const probe =
      "Your node doesn't report its indexes (hsd older than 7.0) — update hsd to 7.0 or newer to send.";
    expect(mapError(probe)).toBe(probe);
  });

  it("names the index the node lacks", () => {
    const remedy = "restart hsd with --index-address and --index-tx";
    expect(
      mapError(`Node RPC error: address index not enabled on this hsd node: ${remedy}`),
    ).toMatch(/isn't address-indexed/);
    const tx = mapError(
      `Node RPC error: transaction index not enabled on this hsd node: ${remedy}`,
    );
    expect(tx).toMatch(/no transaction index/);
    expect(tx).not.toMatch(/address-indexed/);
    const both = mapError(
      `Node RPC error: address and transaction indexes not enabled on this hsd node: ${remedy}`,
    );
    expect(both).toMatch(/neither the address nor the transaction index/);
  });

  it("returns original for unknown errors", () => {
    expect(mapError("something completely unknown")).toBe("something completely unknown");
  });

  it("handles Error objects", () => {
    expect(mapError(new Error("status 403 Forbidden"))).toMatch(/rate-limited/i);
  });

  it("prefixes the mapped message with the mutation stage when given one", () => {
    expect(mapError("insufficient funds", "build")).toBe(
      "Build failed: Insufficient HNS balance for this transaction.",
    );
    expect(mapError("wallet locked", "sign")).toBe(
      "Sign failed: Your signer is locked — click Unlock first.",
    );
    expect(mapError("some raw broadcast error", "broadcast")).toBe(
      "Broadcast failed: some raw broadcast error",
    );
  });

  it("has no stage prefix when no stage is given (unchanged default behavior)", () => {
    expect(mapError("insufficient funds")).toBe("Insufficient HNS balance for this transaction.");
  });
});

describe("mapError: a series out of free coins", () => {
  it("says the coins are held, not that the balance is low", () => {
    const m = mapError("insufficient free coins: 5 coin(s) are held by transactions just sent");
    expect(m).toMatch(/their change is not back yet/);
    expect(m).not.toMatch(/Insufficient HNS balance/);
  });
});

describe("mapError: a refused Nostr publish", () => {
  it("keeps the count of relays and names each one that did not take it", () => {
    const raw =
      "the offer is saved but the relay refused it: Nostr: 1 of 3 relays took the event (2 needed): ws://127.0.0.1:7778: refused the connection (is it running?); ws://127.0.0.1:7779: no answer in time";
    const shown = mapError(raw);
    expect(shown).toContain("1 of 3 relays took the event (2 needed)");
    expect(shown).toContain("ws://127.0.0.1:7778: refused the connection");
    expect(shown).toContain("ws://127.0.0.1:7779: no answer in time");
  });
});
