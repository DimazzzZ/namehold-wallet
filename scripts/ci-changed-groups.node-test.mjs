// Tests for ci-changed-groups.mjs (node --test).
import { test } from "node:test";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";

import { classify, crossReads } from "./ci-changed-groups.mjs";

const ROOT = fileURLToPath(new URL("../", import.meta.url));
const none = { rustReads: new Set(), frontendReads: new Set() };

test("a change to docs alone runs neither side", () => {
  assert.deepEqual(classify(["README.md", "docs/specs/x.md", "CHANGELOG.md", "LICENSE"], none), {
    rust: false,
    frontend: false,
  });
  // A Markdown file inside either tree is still documentation.
  assert.deepEqual(classify(["src-tauri/README.md", "src/components/NOTES.md"], none), {
    rust: false,
    frontend: false,
  });
});

test("a change to the Rust tree runs Rust only", () => {
  assert.deepEqual(
    classify(["src-tauri/src/lib.rs", "src-tauri/Cargo.lock", "rust-toolchain.toml"], none),
    { rust: true, frontend: false },
  );
});

test("a change to the frontend runs the frontend only", () => {
  for (const f of [
    "src/App.tsx",
    "package.json",
    "pnpm-lock.yaml",
    "index.html",
    "secure.html",
    "vite.config.ts",
    "tsconfig.json",
    "public/icon.png",
  ]) {
    assert.deepEqual(classify([f], none), { rust: false, frontend: true }, f);
  }
});

test("any other file runs everything", () => {
  for (const f of [
    ".github/workflows/ci.yml",
    "scripts/regtest.sh",
    "tests/vectors/vectors.json",
    "Makefile",
  ]) {
    assert.deepEqual(classify([f], none), { rust: true, frontend: true }, f);
  }
  assert.deepEqual(classify(["README.md", "scripts/x.mjs"], none), { rust: true, frontend: true });
});

test("a file the other side's tests read runs that side too", () => {
  const reads = {
    rustReads: new Set(["src/lib/auction.ts"]),
    frontendReads: new Set(["src-tauri/src/security.rs"]),
  };
  assert.deepEqual(classify(["src/lib/auction.ts"], reads), { rust: true, frontend: true });
  assert.deepEqual(classify(["src-tauri/src/security.rs"], reads), { rust: true, frontend: true });
  assert.deepEqual(classify(["src/lib/other.ts"], reads), { rust: false, frontend: true });
});

test("documentation the app reads is the frontend's", () => {
  // The Help page reads docs/guides/*.md and its pictures through
  // import.meta.glob: a guide's edit can break the build or a test.
  const reads = {
    rustReads: new Set(),
    frontendReads: new Set(["docs/guides/", "docs/assets/guides/"]),
  };
  assert.deepEqual(classify(["docs/guides/light-mode.md"], reads), { rust: false, frontend: true });
  assert.deepEqual(classify(["docs/assets/guides/send.png"], reads), {
    rust: false,
    frontend: true,
  });
  assert.deepEqual(classify(["docs/specs/x.md"], reads), { rust: false, frontend: false });
});

test("nothing changed runs everything (an empty diff says nothing about what the run checks)", () => {
  assert.deepEqual(classify([], none), { rust: true, frontend: true });
});

test("the repository's own cross reads are found", () => {
  const { rustReads, frontendReads } = crossReads(ROOT);
  // include_str! of frontend files in Rust tests, and ?raw imports of Rust
  // files in frontend tests, as they stand today.
  assert.ok(rustReads.has("src/lib/auction.ts"), [...rustReads].join(", "));
  assert.ok(rustReads.has("src/types/index.ts"), [...rustReads].join(", "));
  assert.ok(frontendReads.has("src-tauri/src/security.rs"), [...frontendReads].join(", "));
  assert.ok(frontendReads.has("src-tauri/src/error.rs"), [...frontendReads].join(", "));
  // Rust tests that read a frontend file through CARGO_MANIFEST_DIR.
  assert.ok(rustReads.has("src/lib/utils.ts"), [...rustReads].join(", "));
  assert.ok(rustReads.has("package.json"), [...rustReads].join(", "));
  // The Help page's guides and pictures, read through import.meta.glob.
  assert.ok(frontendReads.has("docs/guides/"), [...frontendReads].join(", "));
  assert.ok(frontendReads.has("docs/assets/guides/"), [...frontendReads].join(", "));
  // What the real tree's reads make of a guide's edit and of utils.ts.
  const reads = { rustReads, frontendReads };
  assert.deepEqual(classify(["docs/guides/x.md"], reads), { rust: false, frontend: true });
  assert.deepEqual(classify(["src/lib/utils.ts"], reads), { rust: true, frontend: true });
  // Only files outside each side's own tree.
  for (const f of rustReads) assert.ok(!f.startsWith("src-tauri/"), f);
  for (const f of frontendReads) assert.ok(!f.startsWith("src/"), f);
});
