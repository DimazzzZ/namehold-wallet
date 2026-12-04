import { describe, expect, it } from "vitest";
import { syncEtaText } from "../syncEta";

const MIN = 60_000;

// hsd 8.0.0 reports `headers` equal to `blocks`, so the estimate reads the
// rate of `verificationprogress`, the one figure that moves towards 1.
describe("syncEtaText", () => {
  it("needs two samples", () => {
    expect(syncEtaText([])).toBeNull();
    expect(syncEtaText([{ progress: 0.1, at: 0 }])).toBeNull();
  });

  it("says nothing while the progress does not rise", () => {
    expect(
      syncEtaText([
        { progress: 0.5, at: 0 },
        { progress: 0.5, at: MIN },
      ]),
    ).toBeNull();
  });

  it("says nothing at the tip", () => {
    expect(
      syncEtaText([
        { progress: 0.99, at: 0 },
        { progress: 0.99995, at: MIN },
      ]),
    ).toBeNull();
  });

  it("gives minutes under an hour and a half", () => {
    // 1% a minute with 40% left: 40 minutes.
    expect(
      syncEtaText([
        { progress: 0.59, at: 0 },
        { progress: 0.6, at: MIN },
      ]),
    ).toBe("~40 min left (estimate)");
  });

  it("gives hours from an hour and a half", () => {
    // 0.1% a minute with 50% left: 500 minutes.
    expect(
      syncEtaText([
        { progress: 0.499, at: 0 },
        { progress: 0.5, at: MIN },
      ]),
    ).toBe("~8 h left (estimate)");
  });

  it("never says less than a minute", () => {
    expect(
      syncEtaText([
        { progress: 0.9, at: 0 },
        { progress: 0.9998, at: MIN },
      ]),
    ).toBe("~1 min left (estimate)");
  });

  it("reads the rate from the last ten minutes only", () => {
    // The old sample is slow; the last ten minutes moved 10%: 40% left is 40 minutes.
    expect(
      syncEtaText([
        { progress: 0.0, at: 0 },
        { progress: 0.5, at: 20 * MIN },
        { progress: 0.6, at: 30 * MIN },
      ]),
    ).toBe("~40 min left (estimate)");
  });

  it("says nothing once the progress has stood still for the whole window", () => {
    expect(
      syncEtaText([
        { progress: 0.4, at: 0 },
        { progress: 0.5, at: MIN },
        { progress: 0.5, at: 12 * MIN },
      ]),
    ).toBeNull();
  });
});
