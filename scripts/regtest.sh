#!/usr/bin/env bash
# regtest.sh — spin up a disposable Handshake (hsd) regtest node, fund/mine it,
# and run Namehold live-node integration tests against it, then tear it down.
#
# Everything lives under a repo-local, git-ignored data dir (.regtest/) so runs
# are throwaway and NEVER touch the user real ~/.hsd chain.
#
# Usage:
#   scripts/regtest.sh start              # launch node (idempotent), wait for RPC
#   scripts/regtest.sh start --with-wallet  # same, but with the hsd wallet enabled
#   scripts/regtest.sh --with-wallet      # shorthand for the line above
#   scripts/regtest.sh stop               # graceful stop, fall back to pid kill
#   scripts/regtest.sh reset              # stop + wipe .regtest/ (fresh chain)
#   scripts/regtest.sh fund <addr> [n]    # mine n blocks (default 110) to <addr>
#   scripts/regtest.sh mine [n] [addr]    # mine n blocks (default 1)
#   scripts/regtest.sh rpc <method> [..]  # hsd-cli rpc passthrough
#   scripts/regtest.sh run-it             # start (idempotent) + run live suite
#   scripts/regtest.sh start-noaddrindex  # an index-less node (no
#                                         # --index-tx, no --index-address)
#   scripts/regtest.sh stop-noaddrindex   # stop that node
#   scripts/regtest.sh start-cpfp         # an indexed node whose blocks hold
#                                         # only a few transactions (Speed up)
#   scripts/regtest.sh stop-cpfp          # stop that node
#   scripts/regtest.sh start-light        # light mode's pair: a full node
#                                         # serving BIP37 and an SPV node
#                                         # (wallet plugin on) that peers
#                                         # only with it
#   scripts/regtest.sh stop-light         # stop that pair
#
# Requires: hsd + hsd-cli on PATH (brew install hsd, or npm i -g hsd).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
REGTEST_DIR="$REPO_ROOT/.regtest"
PID_FILE="$REGTEST_DIR/hsd.pid"

RPC_HOST="127.0.0.1"
RPC_PORT="14037"
RPC_URL="http://$RPC_HOST:$RPC_PORT"
API_KEY="test"
NETWORK="regtest"
WALLET_PORT="14039"
WALLET_URL="http://$RPC_HOST:$WALLET_PORT"
# Set by --with-wallet: leave the hsd wallet plugin enabled (default: --no-wallet).
WITH_WALLET=0

# A node without --index-tx and --index-address, for the live_noaddrindex_*
# tests: its own ports and data dir, its own chain (it does not connect to the
# indexed node).
NOADDR_DIR="$REGTEST_DIR/noaddrindex"
NOADDR_PID_FILE="$NOADDR_DIR/hsd.pid"
NOADDR_PORT="34037"
NOADDR_URL="http://$RPC_HOST:$NOADDR_PORT"

# An indexed node whose block template holds only a few transactions, for
# the Speed up live test (live_cpfp_*): `--max-weight` caps the template
# (hsd lib/node/fullnode.js passes it to the miner, lib/mining/miner.js),
# whose weight starts at the 4000 reserved for the coinbase. 5700 leaves room
# for three 1-in-2-out sends (557 weight units each) and not a fourth. Its own
# ports and data dir, its own chain (it does not connect to the other nodes).
CPFP_DIR="$REGTEST_DIR/cpfp"
CPFP_PID_FILE="$CPFP_DIR/hsd.pid"
CPFP_PORT="44037"
CPFP_URL="http://$RPC_HOST:$CPFP_PORT"
CPFP_MAX_WEIGHT="5700"

# Light mode's pair (spec 2026-12-07): a full node that serves BIP37 filters
# (hsd serves merkle blocks only with --bip37) and an SPV node that peers only
# with it, its wallet plugin two ports above its HTTP port as light mode reads
# it. Their own data dirs and ports, their own chain.
LIGHT_FULL_DIR="$REGTEST_DIR/light-full"
LIGHT_FULL_PORT="54037"
LIGHT_FULL_P2P="54038"
LIGHT_FULL_URL="http://$RPC_HOST:$LIGHT_FULL_PORT"
LIGHT_SPV_DIR="$REGTEST_DIR/light-spv"
LIGHT_SPV_PORT="64037"
LIGHT_SPV_URL="http://$RPC_HOST:$LIGHT_SPV_PORT"

log()  { printf '[regtest] %s\n' "$*" >&2; }
die()  { printf '[regtest] error: %s\n' "$*" >&2; exit 1; }

# The last lines of the debug log of the node whose data dir is $1, for an
# error about a node that did not come up. hsd --daemon prints nothing when
# the node exits on startup, and some of those errors never reach the log.
node_log_tail() {
  local f="$1/$NETWORK/debug.log"
  [ -f "$f" ] || return 0
  printf '[regtest] last lines of %s:\n' "$f" >&2
  grep -v '^\[D' "$f" | tail -8 >&2 || true
  log "an error hsd hits while it starts (a port in use, for one) goes to stderr, which --daemon drops: run the same hsd command without --daemon to see it"
}

# True if pid $1 is a live hsd process. hsd renames its process to "hsd";
# a pid file left behind by a node that exited may name any process since.
is_hsd_pid() {
  [ -n "${1:-}" ] && [ "$(ps -o comm= -p "$1" 2>/dev/null | tr -d ' ')" = "hsd" ]
}

need() { command -v "$1" >/dev/null 2>&1 || die "'$1' not found on PATH (install hsd: brew install hsd, or npm i -g hsd)"; }

# hsd-cli rpc wrapper.
cli() {
  need hsd-cli
  hsd-cli --network="$NETWORK" --api-key="$API_KEY" rpc "$@"
}

# True if the node answers RPC.
rpc_alive() {
  cli getblockchaininfo >/dev/null 2>&1
}

# Guard: refuse to operate on anything but the explicit repo-local .regtest dir.
assert_safe_regtest_dir() {
  case "$REGTEST_DIR" in
    ""|"/"|"$HOME"|"$HOME/") die "refusing to operate on unsafe path: '$REGTEST_DIR'" ;;
  esac
  [ "$REGTEST_DIR" = "$REPO_ROOT/.regtest" ] || die "REGTEST_DIR drifted from repo-local path: '$REGTEST_DIR'"
}

# True if the hsd wallet HTTP API answers (only up when started --with-wallet).
wallet_alive() {
  curl -fsS --max-time 2 -u "x:$API_KEY" "$WALLET_URL/" >/dev/null 2>&1
}

print_wallet_info() {
  log "wallet API: $WALLET_URL (port $WALLET_PORT, api-key=$API_KEY, wallet id: primary)"
}

cmd_start() {
  need hsd
  assert_safe_regtest_dir
  if rpc_alive; then
    log "node already responding on $RPC_URL"
    if [ "$WITH_WALLET" = 1 ]; then
      need curl
      wallet_alive || die "node is running without the wallet; run: regtest.sh stop, then start --with-wallet"
      print_wallet_info
    fi
    return 0
  fi
  mkdir -p "$REGTEST_DIR"
  local wallet_flags=(--no-wallet)
  [ "$WITH_WALLET" = 1 ] && wallet_flags=(--wallet-http-host="$RPC_HOST")
  log "starting hsd regtest node (prefix=$REGTEST_DIR, wallet=$([ "$WITH_WALLET" = 1 ] && echo on || echo off))"
  # --index-address --index-tx are REQUIRED and must be set from a fresh chain;
  # hsd cannot add an index to an existing chain (run reset if the dir was ever
  # created without them).
  # --no-dns: the stand needs no DNS server, and hsd's fixed DNS ports clash
  # with whatever else on this machine holds them (syslogd once held one of
  # the light pair's), which ends the node on startup.
  hsd --network="$NETWORK" --no-dns \
      --index-address --index-tx \
      --http-host="$RPC_HOST" --api-key="$API_KEY" \
      --prefix="$REGTEST_DIR" \
      "${wallet_flags[@]}" \
      --daemon
  pgrep -f "hsd .*--prefix=$REGTEST_DIR" | head -1 > "$PID_FILE" 2>/dev/null || true

  log "waiting for RPC on $RPC_URL ..."
  local tries=0
  until rpc_alive; do
    tries=$((tries + 1))
    if [ "$tries" -ge 30 ]; then node_log_tail "$REGTEST_DIR"; die "node did not answer RPC within ~15s"; fi
    sleep 0.5
  done
  log "node up on $RPC_URL (api-key=$API_KEY)"
  if [ "$WITH_WALLET" = 1 ]; then
    print_wallet_info
  fi
}

cmd_stop() {
  if rpc_alive; then
    log "stopping node via RPC"
    cli stop >/dev/null 2>&1 || true
    local tries=0
    while rpc_alive && [ "$tries" -lt 20 ]; do sleep 0.5; tries=$((tries + 1)); done
  fi
  if [ -f "$PID_FILE" ]; then
    local pid; pid="$(cat "$PID_FILE" 2>/dev/null || true)"
    if is_hsd_pid "${pid:-}"; then
      log "pid $pid still alive; sending TERM"
      kill "$pid" 2>/dev/null || true
    fi
    rm -f "$PID_FILE"
  fi
  log "stopped"
}

# hsd-cli rpc against the index-less node.
noaddr_cli() {
  need hsd-cli
  hsd-cli --network="$NETWORK" --api-key="$API_KEY" --http-port="$NOADDR_PORT" rpc "$@"
}

noaddr_alive() {
  noaddr_cli getblockchaininfo >/dev/null 2>&1
}

cmd_start_noaddrindex() {
  need hsd
  assert_safe_regtest_dir
  if noaddr_alive; then
    log "index-less node already responding on $NOADDR_URL"
    return 0
  fi
  mkdir -p "$NOADDR_DIR"
  log "starting index-less hsd regtest node (prefix=$NOADDR_DIR)"
  # No --index-tx, no --index-address: hsd then answers GET /coin/address and
  # GET /tx/address with an empty list, never an error.
  hsd --network="$NETWORK" --no-wallet --listen=false \
      --http-host="$RPC_HOST" --http-port="$NOADDR_PORT" --port=34038 \
      --no-dns --api-key="$API_KEY" \
      --prefix="$NOADDR_DIR" \
      --daemon
  pgrep -f "hsd .*--prefix=$NOADDR_DIR" | head -1 > "$NOADDR_PID_FILE" 2>/dev/null || true

  local tries=0
  until noaddr_alive; do
    tries=$((tries + 1))
    if [ "$tries" -ge 30 ]; then node_log_tail "$NOADDR_DIR"; die "index-less node did not answer RPC within ~15s"; fi
    sleep 0.5
  done
  log "index-less node up on $NOADDR_URL (api-key=$API_KEY)"
}

cmd_stop_noaddrindex() {
  if noaddr_alive; then
    log "stopping index-less node via RPC"
    noaddr_cli stop >/dev/null 2>&1 || true
    local tries=0
    while noaddr_alive && [ "$tries" -lt 20 ]; do sleep 0.5; tries=$((tries + 1)); done
  fi
  if [ -f "$NOADDR_PID_FILE" ]; then
    local pid; pid="$(cat "$NOADDR_PID_FILE" 2>/dev/null || true)"
    if is_hsd_pid "${pid:-}"; then
      log "pid $pid still alive; sending TERM"
      kill "$pid" 2>/dev/null || true
    fi
    rm -f "$NOADDR_PID_FILE"
  fi
  log "index-less node stopped"
}

# hsd-cli rpc against the Speed up node.
cpfp_cli() {
  need hsd-cli
  hsd-cli --network="$NETWORK" --api-key="$API_KEY" --http-port="$CPFP_PORT" rpc "$@"
}

cpfp_alive() {
  cpfp_cli getblockchaininfo >/dev/null 2>&1
}

cmd_start_cpfp() {
  need hsd
  assert_safe_regtest_dir
  if cpfp_alive; then
    log "Speed up node already responding on $CPFP_URL"
    return 0
  fi
  mkdir -p "$CPFP_DIR"
  log "starting Speed up hsd regtest node (prefix=$CPFP_DIR, max-weight=$CPFP_MAX_WEIGHT)"
  hsd --network="$NETWORK" --no-wallet --listen=false \
      --index-address --index-tx \
      --max-weight="$CPFP_MAX_WEIGHT" \
      --http-host="$RPC_HOST" --http-port="$CPFP_PORT" --port=44038 \
      --no-dns --api-key="$API_KEY" \
      --prefix="$CPFP_DIR" \
      --daemon > "$CPFP_PID_FILE"
  # `--daemon` prints the node's pid; hsd renames its process to "hsd", so
  # `pgrep -f` on the prefix finds nothing.
  grep -qE '^[0-9]+$' "$CPFP_PID_FILE" || die "hsd --daemon printed no pid: $(cat "$CPFP_PID_FILE")"

  local tries=0
  until cpfp_alive; do
    tries=$((tries + 1))
    if [ "$tries" -ge 30 ]; then node_log_tail "$CPFP_DIR"; die "Speed up node did not answer RPC within ~15s"; fi
    sleep 0.5
  done
  log "Speed up node up on $CPFP_URL (api-key=$API_KEY)"
}

cmd_stop_cpfp() {
  local pid=""
  [ -f "$CPFP_PID_FILE" ] && pid="$(cat "$CPFP_PID_FILE" 2>/dev/null || true)"
  if cpfp_alive; then
    log "stopping Speed up node via RPC"
    cpfp_cli stop >/dev/null 2>&1 || true
  fi
  # hsd answers RPC for a while after `stop`: wait for the process itself, so
  # a start right after finds the data dir free (the live test restarts it).
  local tries=0
  while is_hsd_pid "$pid" && [ "$tries" -lt 40 ]; do
    sleep 0.5; tries=$((tries + 1))
  done
  if is_hsd_pid "$pid"; then
    log "pid $pid still alive; sending TERM"
    kill "$pid" 2>/dev/null || true
    sleep 1
  fi
  rm -f "$CPFP_PID_FILE"
  log "Speed up node stopped"
}

light_full_cli() {
  need hsd-cli
  hsd-cli --network="$NETWORK" --api-key="$API_KEY" --http-port="$LIGHT_FULL_PORT" rpc "$@"
}

light_spv_cli() {
  need hsd-cli
  hsd-cli --network="$NETWORK" --api-key="$API_KEY" --http-port="$LIGHT_SPV_PORT" rpc "$@"
}

cmd_start_light() {
  need hsd
  assert_safe_regtest_dir
  # A fresh pair every start: hsd keeps a wallet per profile id, and the live
  # test's fixed profile id would find an earlier run's key there.
  if ! light_full_cli getblockchaininfo >/dev/null 2>&1 && ! light_spv_cli getblockchaininfo >/dev/null 2>&1; then
    rm -rf "$LIGHT_FULL_DIR" "$LIGHT_SPV_DIR"
  fi
  mkdir -p "$LIGHT_FULL_DIR" "$LIGHT_SPV_DIR"
  if ! light_full_cli getblockchaininfo >/dev/null 2>&1; then
    log "starting light mode's full node (prefix=$LIGHT_FULL_DIR)"
    hsd --network="$NETWORK" --no-wallet --bip37 \
        --index-address --index-tx \
        --http-host="$RPC_HOST" --http-port="$LIGHT_FULL_PORT" \
        --listen --host="$RPC_HOST" --port="$LIGHT_FULL_P2P" --brontide-port=54048 \
        --no-dns --api-key="$API_KEY" \
        --prefix="$LIGHT_FULL_DIR" --daemon
  fi
  if ! light_spv_cli getblockchaininfo >/dev/null 2>&1; then
    log "starting light mode's SPV node (prefix=$LIGHT_SPV_DIR)"
    hsd --network="$NETWORK" --spv --listen=false \
        --only="$RPC_HOST:$LIGHT_FULL_P2P" \
        --http-host="$RPC_HOST" --http-port="$LIGHT_SPV_PORT" --port=64038 \
        --wallet-http-host="$RPC_HOST" --wallet-http-port=64039 \
        --no-dns --api-key="$API_KEY" \
        --prefix="$LIGHT_SPV_DIR" --daemon
  fi
  local tries=0
  until light_full_cli getblockchaininfo >/dev/null 2>&1 && light_spv_cli getblockchaininfo >/dev/null 2>&1; do
    tries=$((tries + 1))
    if [ "$tries" -ge 40 ]; then
      node_log_tail "$LIGHT_FULL_DIR"
      node_log_tail "$LIGHT_SPV_DIR"
      die "light mode's nodes did not answer RPC within ~20s"
    fi
    sleep 0.5
  done
  log "light mode's full node: $LIGHT_FULL_URL, SPV node: $LIGHT_SPV_URL (api-key=$API_KEY)"
  log "run: HNS_IT_LIGHT_FULL_URL=$LIGHT_FULL_URL HNS_IT_LIGHT_URL=$LIGHT_SPV_URL HNS_IT_LIGHT_API_KEY=$API_KEY cargo test --manifest-path src-tauri/Cargo.toml live_light -- --test-threads=1"
}

cmd_stop_light() {
  light_spv_cli stop >/dev/null 2>&1 || true
  light_full_cli stop >/dev/null 2>&1 || true
  local tries=0
  while { pgrep -f "hsd .*--prefix=$LIGHT_SPV_DIR" >/dev/null || pgrep -f "hsd .*--prefix=$LIGHT_FULL_DIR" >/dev/null; } && [ "$tries" -lt 40 ]; do
    sleep 0.5; tries=$((tries + 1))
  done
  log "light mode's nodes stopped"
}

cmd_reset() {
  assert_safe_regtest_dir
  cmd_stop_light
  cmd_stop_cpfp
  cmd_stop_noaddrindex
  cmd_stop
  if [ -d "$REGTEST_DIR" ]; then
    log "removing data dir $REGTEST_DIR"
    rm -rf "$REGTEST_DIR"
  fi
  log "reset complete (fresh chain on next start)"
}

cmd_fund() {
  local addr="${1:-}"; local n="${2:-110}"
  [ -n "$addr" ] || die "usage: regtest.sh fund <address> [nblocks]"
  rpc_alive || die "node not running (run: regtest.sh start)"
  log "mining $n blocks to $addr (regtest coinbase matures after 2)"
  cli generatetoaddress "$n" "$addr" >/dev/null
  log "funded"
}

cmd_mine() {
  local n="${1:-1}"; local addr="${2:-}"
  rpc_alive || die "node not running (run: regtest.sh start)"
  if [ -z "$addr" ]; then
    addr="$(cli getnewaddress 2>/dev/null || true)"
    [ -n "$addr" ] || die "no address given and node has --no-wallet; pass an address: regtest.sh mine $n <addr>"
  fi
  log "mining $n blocks to $addr"
  cli generatetoaddress "$n" "$addr" >/dev/null
}

cmd_rpc() {
  [ "$#" -ge 1 ] || die "usage: regtest.sh rpc <method> [args...]"
  cli "$@"
}

cmd_run_it() {
  need cargo
  cmd_start
  log "running live-node integration suite against $RPC_URL"
  HNS_IT_NODE_URL="$RPC_URL" \
  HNS_IT_NODE_API_KEY="$API_KEY" \
    cargo test --manifest-path "$REPO_ROOT/src-tauri/Cargo.toml" live_ \
      -- --nocapture --test-threads=1
}

main() {
  # --with-wallet may appear anywhere; strip it and, if it is the only
  # argument, imply the start subcommand.
  local args=() a
  for a in "$@"; do
    if [ "$a" = "--with-wallet" ]; then WITH_WALLET=1; else args+=("$a"); fi
  done
  set -- ${args[@]+"${args[@]}"}
  if [ "$WITH_WALLET" = 1 ] && [ "$#" -eq 0 ]; then set -- start; fi
  local sub="${1:-}"; shift || true
  case "$sub" in
    start)   cmd_start "$@" ;;
    stop)    cmd_stop "$@" ;;
    reset)   cmd_reset "$@" ;;
    fund)    cmd_fund "$@" ;;
    mine)    cmd_mine "$@" ;;
    rpc)     cmd_rpc "$@" ;;
    run-it)  cmd_run_it "$@" ;;
    start-noaddrindex) cmd_start_noaddrindex "$@" ;;
    stop-noaddrindex)  cmd_stop_noaddrindex "$@" ;;
    start-cpfp)        cmd_start_cpfp "$@" ;;
    stop-cpfp)         cmd_stop_cpfp "$@" ;;
    start-light)       cmd_start_light "$@" ;;
    stop-light)        cmd_stop_light "$@" ;;
    ""|-h|--help|help)
      sed -n '2,25p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      ;;
    *) die "unknown subcommand: '$sub' (try: start stop reset fund mine rpc run-it start-noaddrindex stop-noaddrindex start-cpfp stop-cpfp start-light stop-light)" ;;
  esac
}

main "$@"
