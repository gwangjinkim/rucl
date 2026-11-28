#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RUCL_BIN="${RUCL_BIN:-$ROOT_DIR/target/release/rucl}"
if [ ! -x "$RUCL_BIN" ]; then
  cargo build --release --quiet -p rucl-cli
fi

"$RUCL_BIN" mcp <<'JSONRPC'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"demo-agent","version":"1.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"eval_form","arguments":{"code":"(progn (defparameter *balance* 100) (defun apply-ledger (xs) (dolist (d xs) (setq *balance* (+ *balance* d)) (/ 1000 *balance*)) *balance*))"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"trace_record","arguments":{"code":"(apply-ledger '(30 -130 50))"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"timeline_summary","arguments":{}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"timeline_reverse_watch","arguments":{"target":"*BALANCE*"}}}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"timeline_fork_and_replay","arguments":{"branch_name":"fix-zero-guard","patch_code":"(defun apply-ledger (xs) (dolist (d xs) (setq *balance* (+ *balance* d)) (unless (= *balance* 0) (/ 1000 *balance*))) *balance*)"}}}
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"commit_branch","arguments":{"branch_id":"fix-zero-guard"}}}
{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"eval_form","arguments":{"code":"(progn (setq *balance* 100) (apply-ledger '(30 -130 50)))"}}}
JSONRPC
