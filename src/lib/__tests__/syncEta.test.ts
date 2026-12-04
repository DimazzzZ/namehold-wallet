import { describe, expect, it } from "vitest";
import { syncEtaText } from "../syncEta";

const MIN = 60_000;

describe("syncEtaText", () => {
  it("needs two samples", () => {
    expect(syncEtaText([], 100)).toBeNull();
    expect(syncEtaText([{ height: 1, at: 0 }], 100)).toBeNull();
  });

  it("needs the tip height", () => {
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 1000, at: MIN },
        ],
        null,
      ),
    ).toBeNull();
  });

  it("says nothing while the height does not rise", () => {
    expect(
      syncEtaText(
        [
          { height: 500, at: 0 },
          { height: 500, at: MIN },
        ],
        1000,
      ),
    ).toBeNull();
  });

  it("says nothing at the tip", () => {
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 1000, at: MIN },
        ],
        1000,
      ),
    ).toBeNull();
  });

  it("gives minutes under an hour and a half", () => {
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 1000, at: MIN },
        ],
        61_000,
      ),
    ).toBe("~60 min left (estimate)");
  });

  it("gives hours from an hour and a half", () => {
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 1000, at: MIN },
        ],
        121_000,
      ),
    ).toBe("~2 h left (estimate)");
  });

  it("never says less than a minute", () => {
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 1000, at: MIN },
        ],
        1001,
      ),
    ).toBe("~1 min left (estimate)");
  });

  it("reads the rate from the last ten minutes only", () => {
    // An old, slow sample is ignored: 1000 blocks/min recently.
    expect(
      syncEtaText(
        [
          { height: 0, at: 0 },
          { height: 10, at: 20 * MIN },
          { height: 10_010, at: 30 * MIN },
        ],
        70_010,
      ),
    ).toBe("~60 min left (estimate)");
  });
});
