#!/usr/bin/env node
// Which sides of CI a pull request's changes need: the Rust jobs, the
// frontend jobs, both, or neither. The jobs a pull request skips by this
// report "skipped", which a required check counts as passing; push to main
// runs everything regardless (ci.yml).
//
// A file is documentation (*.md anywhere, docs/**, LICENSE), Rust
// (src-tauri/**, rust-toolchain.toml) or frontend (src/**, the package and
// Vite/TypeScript configuration, public/**). Any other file runs both sides:
// only what is known to be safe is skipped. A file one side's tests read from
// the other side's tree (include_str! in Rust, a `src-tauri/…` import in the
// frontend) runs that side too; those reads are found in the tree at run
// time, so a new one needs no edit here. An empty list runs both.
//
// usage: node scripts/ci-changed-groups.mjs BASE HEAD
//   prints `rust=true|false` and `frontend=true|false`, and appends them to
//   $GITHUB_OUTPUT when it is set. Tests: ci-changed-groups.node-test.mjs.
import { spawnSync } from "node:child_process";
import { appendFileSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, normalize, relative, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const FRONTEND_FILES = new Set([
  "package.json",
  "pnpm-lock.yaml",
  "pnpm-workspace.yaml",
  "index.html",
  "secure.html",
  "vite.config.ts",
  "vite.chunks.ts",
  "vite.chunks.test.ts",
  "eslint.config.js",
  ".prettierrc",
  ".prettierignore",
]);

const isDocs = (f) => f.endsWith(".md") || f.startsWith("docs/") || /^LICENSE/.test(f);
const isRust = (f) => f.startsWith("src-tauri/") || f === "rust-toolchain.toml";
const isFrontend = (f) =>
  f.startsWith("src/") ||
  f.startsWith("public/") ||
  FRONTEND_FILES.has(f) ||
  /^tsconfig[^/]*\.json$/.test(f);

/** The sides `files` need, given the files each side reads from the other's tree. */
export function classify(files, { rustReads, frontendReads }) {
  if (files.length === 0) return { rust: true, frontend: true };
  let rust = false;
  let frontend = false;
  for (const f of files) {
    if (isDocs(f)) continue;
    if (isRust(f)) {
      rust = true;
      if (frontendReads.has(f)) frontend = true;
    } else if (isFrontend(f)) {
      frontend = true;
      if (rustReads.has(f)) rust = true;
    } else {
      return { rust: true, frontend: true };
    }
  }
  return { rust, frontend };
}

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === "node_modules" || e.name === "target" || e.name.startsWith(".")) continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) walk(p, out);
    else out.push(p);
  }
  return out;
}

const toRepo = (root, abs) => relative(root, abs).split(sep).join("/");

/** Files under `root` that Rust code includes from outside src-tauri, and
 *  src-tauri files the frontend imports. */
export function crossReads(root) {
  const rustReads = new Set();
  for (const file of walk(join(root, "src-tauri", "src")).filter((f) => f.endsWith(".rs"))) {
    const body = readFileSync(file, "utf8");
    for (const m of body.matchAll(/include_(?:str|bytes)!\(\s*"([^"]+)"\s*\)/g)) {
      const target = toRepo(root, normalize(join(dirname(file), m[1])));
      if (!target.startsWith("src-tauri/") && !target.startsWith("..")) rustReads.add(target);
    }
  }
  const frontendReads = new Set();
  const frontendFiles = walk(join(root, "src")).filter((f) => /\.(ts|tsx|js|mjs)$/.test(f));
  for (const file of frontendFiles) {
    const body = readFileSync(file, "utf8");
    for (const m of body.matchAll(/["']((?:\.\.\/)+src-tauri\/[^"'?]+)/g)) {
      const target = toRepo(root, normalize(join(dirname(file), m[1])));
      if (target.startsWith("src-tauri/")) frontendReads.add(target);
    }
  }
  return { rustReads, frontendReads };
}

function main() {
  const [base, head] = process.argv.slice(2);
  if (!base || !head || process.argv.length > 4) {
    console.error("usage: ci-changed-groups.mjs BASE HEAD");
    process.exit(2);
  }
  const root = fileURLToPath(new URL("../", import.meta.url));
  const diff = spawnSync("git", ["diff", "--name-only", "-z", base, head], {
    cwd: root,
    encoding: "utf8",
  });
  if (diff.status !== 0) {
    console.error(`git diff failed: ${diff.stderr}`);
    process.exit(1);
  }
  const files = diff.stdout.split("\0").filter(Boolean);
  const groups = classify(files, crossReads(root));
  const lines = `rust=${groups.rust}\nfrontend=${groups.frontend}\n`;
  console.log(`${files.length} file(s) changed`);
  process.stdout.write(lines);
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, lines);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
