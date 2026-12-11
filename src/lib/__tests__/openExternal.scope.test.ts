/**
 * Contract: every link the app hands to the system browser is inside the
 * opener plugin's grant in `src-tauri/capabilities/default.json`.
 *
 * The grant lists the hosts the app links to and nothing else, so a page that
 * runs script in the main window cannot send data out in a URL. A link to a
 * host missing from the grant fails silently in the app (the plugin refuses
 * it), so this test is where a new link host shows up: add the host to the
 * grant, and to the pinned list in `capability_acl_tests.rs`, on purpose.
 */
import { describe, it, expect } from "vitest";
import capability from "../../../src-tauri/capabilities/default.json";
import {
  GITHUB_REPO_URL,
  explorerAddressUrl,
  explorerBlockUrl,
  explorerNameUrl,
  explorerTxUrl,
  resolveReleaseNotesHref,
} from "../openExternal";
import { icannApplicationUrl } from "../icann";
import { NEW_ISSUE_URL } from "../../components/exchange/ExchangeBanners";

const GUIDES = import.meta.glob<string>("../../../docs/guides/*.md", {
  query: "?raw",
  import: "default",
  eager: true,
});
const SOURCES = import.meta.glob<string>(
  ["../../components/WalletView.tsx", "../../components/NamebaseDashboard.tsx"],
  { query: "?raw", import: "default", eager: true },
);

type Grant = { identifier: string; allow: { url: string }[] };

function openerPatterns(): string[] {
  const grant = capability.permissions.find(
    (p): p is Grant => typeof p === "object" && p.identifier === "opener:allow-open-url",
  );
  if (!grant) throw new Error("no scoped opener grant in default.json");
  return grant.allow.map((a) => a.url);
}

/** `https://host/*` matches that exact host, any path and query. */
function allowed(url: string, patterns: string[]): boolean {
  const u = new URL(url);
  return patterns.some((p) => {
    const want = new URL(p.replace(/\*$/, ""));
    return (
      u.protocol === want.protocol &&
      u.host === want.host &&
      u.username === "" &&
      u.password === "" &&
      u.pathname.startsWith(want.pathname)
    );
  });
}

describe("links the app opens", () => {
  const patterns = openerPatterns();

  it("the matcher refuses what the grant refuses", () => {
    expect(allowed("https://shakeshift.com/name/x", patterns)).toBe(true);
    expect(allowed("https://shakeshift.com.evil.example/", patterns)).toBe(false);
    expect(allowed("http://shakeshift.com/name/x", patterns)).toBe(false);
    expect(allowed("https://github.com/someone-else/x", patterns)).toBe(false);
  });

  it("every link built in the app is granted", () => {
    const built = [
      explorerTxUrl("ab".repeat(32)),
      explorerNameUrl("näme"),
      explorerAddressUrl("hs1qxyz"),
      explorerBlockUrl(1),
      resolveReleaseNotesHref("docs/RECOVER_LOST_BIDS.md", "v0.10.0"),
      `${GITHUB_REPO_URL}/issues`,
      NEW_ISSUE_URL,
      icannApplicationUrl("1-1234-56789"),
      // Built by the backend: Rosen's event page and a DexScreener pair.
      "https://app.rosen.tech/events/abc",
      "https://dexscreener.com/ethereum/0xabc",
    ];
    for (const url of built) expect(allowed(url, patterns), url).toBe(true);
  });

  it("every link in a component constant and in a guide is granted", () => {
    const texts = [...Object.values(SOURCES), ...Object.values(GUIDES)];
    expect(Object.keys(GUIDES).length).toBeGreaterThan(0);
    const urls = texts.flatMap((t) => t.match(/https:\/\/[^\s)"'`>\]]+/g) ?? []);
    expect(urls.length).toBeGreaterThan(3);
    for (const raw of urls) {
      const url = raw.replace(/[.,;:]+$/, "");
      if (url.includes("${")) continue; // a template, checked through the builders above
      expect(allowed(url, patterns), url).toBe(true);
    }
  });
});
