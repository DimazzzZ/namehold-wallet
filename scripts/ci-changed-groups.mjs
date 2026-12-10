#!/usr/bin/env node
// Which sides of CI a pull request's changes need: the Rust jobs, the
// frontend jobs, both, or neither. The jobs a pull request skips by this
// report "skipped", which a required check counts as passing; push to main
// runs everything regardless (ci.yml).
//
// A file is documentation (*.md anywhere, docs/**, LICENSE), Rust
// (src-tauri/**, rust-toolchain.toml) or frontend (src/**, the package and
// Vite/TypeScript configuration, public/**). Any other file runs both sides:
// only what is known to be safe is skipped. A file one side reads from
// outside its own tree runs that side too, whatever its kind, documentation
// included: the frontend's relative paths out of src/ (imports, `?raw`,
// import.meta.glob patterns, matched by the part before their first `*`),
// and Rust's include_str!/include_bytes! (relative to the file) and "../…"
// literals (relative to src-tauri/, as CARGO_MANIFEST_DIR joins them). Those
// reads are found in the tree at run time, so a new one needs no edit here.
// An empty list runs both.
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

/** Whether `f` is one of `reads`: a path, or a directory prefix ending in "/". */
function readBy(reads, f) {
  if (reads.has(f)) return true;
  for (const r of reads) if (r.endsWith("/") && f.startsWith(r)) return true;
  return false;
}

/** The sides `files` need, given what each side reads from outside its tree. */
export function classify(files, { rustReads, frontendReads }) {
  if (files.length === 0) return { rust: true, frontend: true };
  let rust = false;
  let frontend = false;
  for (const f of files) {
    if (readBy(rustReads, f)) rust = true;
    if (readBy(frontendReads, f)) frontend = true;
    if (isDocs(f)) continue;
    if (isRust(f)) rust = true;
    else if (isFrontend(f)) frontend = true;
    else return { rust: true, frontend: true };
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

/** A read target as a repo path, or its directory prefix for a glob. */
function target(root, base, rel) {
  const star = rel.indexOf("*");
  const fixed = star >= 0 ? rel.slice(0, rel.lastIndexOf("/", star) + 1) : rel;
  const t = toRepo(root, normalize(join(base, fixed)));
  return star >= 0 && !t.endsWith("/") ? `${t}/` : t;
}

/** What each side reads from outside its own tree: Rust from outside
 *  src-tauri, the frontend from outside src. */
export function crossReads(root) {
  const rustReads = new Set();
  const tauri = join(root, "src-tauri");
  for (const file of walk(tauri).filter((f) => f.endsWith(".rs"))) {
    const body = readFileSync(file, "utf8");
    for (const m of body.matchAll(/include_(?:str|bytes)!\(\s*"([^"]+)"\s*\)/g)) {
      rustReads.add(target(root, dirname(file), m[1]));
    }
    // A "../…" literal elsewhere is joined to CARGO_MANIFEST_DIR (src-tauri).
    for (const m of body.matchAll(/"(\.\.\/[^"\s]+)"/g)) rustReads.add(target(root, tauri, m[1]));
  }
  for (const r of [...rustReads]) {
    if (r.startsWith("src-tauri/") || r.startsWith("..")) rustReads.delete(r);
  }
  const frontendReads = new Set();
  const src = join(root, "src");
  for (const file of walk(src).filter((f) => /\.(ts|tsx|js|mjs)$/.test(f))) {
    const body = readFileSync(file, "utf8");
    for (const m of body.matchAll(/["'`]!?((?:\.\.\/)+[^"'`?\s]+)/g)) {
      frontendReads.add(target(root, dirname(file), m[1]));
    }
  }
  for (const r of [...frontendReads]) {
    if (r.startsWith("src/") || r.startsWith("..")) frontendReads.delete(r);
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
