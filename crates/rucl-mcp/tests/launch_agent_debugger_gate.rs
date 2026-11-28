//! Phase 6 Launch Acceptance Gate: Full Autonomous AI-Agent Time-Travel & Debugging Loop via MCP.
//!
//! Exercises the end-to-end JSON-RPC 2.0 MCP loop (`initialize`, `eval_form`, `trace_record`,
//! `timeline_summary`, `timeline_reverse_watch`, `timeline_step_back`, `timeline_step_forward`,
//! `timeline_goto`, `patch_sexp`, `timeline_fork_and_replay`, `commit_branch`, `lint_and_fix`,
//! `verify_contract`, `introspect_symbol`, `xref`) and verifies sub-500ms execution.

use rucl_mcp::McpServer;
use serde_json::{Value, json};
use std::time::Instant;

#[allow(clippy::needless_pass_by_value)]
fn rpc(mcp: &mut McpServer, id: u64, method: &str, params: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let raw = mcp
        .handle_jsonrpc_message(&req.to_string())
        .expect("JSON-RPC call with id must return a response");
    serde_json::from_str(&raw).expect("valid JSON-RPC response")
}

#[allow(clippy::needless_pass_by_value)]
fn tool(mcp: &mut McpServer, id: u64, name: &str, args: Value) -> Value {
    let resp = rpc(mcp, id, "tools/call", json!({ "name": name, "arguments": args }));
    assert!(
        resp.get("error").is_none(),
        "MCP tool {name} returned JSON-RPC error: {resp}"
    );
    let result = &resp["result"];
    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"].as_str().expect("tool text");
    serde_json::from_str(text).expect("structured JSON in tool content")
}

#[test]
fn launch_gate_autonomous_mcp_time_travel_patch_replay_and_commit() {
    let started = Instant::now();
    let mut mcp = McpServer::new();

    // 1. Handshake & capability negotiation
    let init = rpc(
        &mut mcp,
        1,
        "initialize",
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "launch-agent", "version": "1.0" }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "rucl-mcp");
    assert!(
        mcp.handle_jsonrpc_message(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()
        )
        .is_none()
    );
    let tools = rpc(&mut mcp, 2, "tools/list", json!({}));
    assert_ne!(tools["result"]["tools"].as_array().unwrap().len(), 0);

    // 2. Define stateful buggy ledger pipeline in live VM
    let initial_source = r#"(defparameter *balance* 100)
(defun apply-ledger (deltas)
  (dolist (d deltas)
    (setq *balance* (+ *balance* d))
    (/ 1000 *balance*))
  *balance*)
"#;
    let def_res = tool(&mut mcp, 3, "eval_form", json!({ "code": initial_source }));
    assert_eq!(def_res["status"], "OK");

    // 3. Record execution -> fails when delta -130 zeroes out *balance* (100 + 30 - 130 = 0)
    let rec = tool(
        &mut mcp,
        4,
        "trace_record",
        json!({ "code": "(apply-ledger '(30 -130 50))" }),
    );
    assert!(rec["error"].as_str().is_some(), "expected div-by-zero error: {rec}");
    let summary = tool(&mut mcp, 5, "timeline_summary", json!({}));
    assert!(summary["total_steps"].as_u64().unwrap() >= 2);

    // 4. Reverse watchpoint pinpoints exact mutation that set *BALANCE* = 0, step back/forward
    let watch = tool(
        &mut mcp,
        6,
        "timeline_reverse_watch",
        json!({ "target": "*BALANCE*" }),
    );
    let hits = watch["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "expected writes 100->130 and 130->0: {watch}");
    assert_eq!(hits[0]["new_val"], "0");
    assert_eq!(hits[1]["new_val"], "130");

    let back = tool(&mut mcp, 7, "timeline_step_back", json!({ "steps": 1 }));
    assert!(back["current_step"].is_u64());
    let fwd = tool(&mut mcp, 8, "timeline_step_forward", json!({ "steps": 1 }));
    assert!(fwd["current_step"].is_u64());
    tool(&mut mcp, 9, "timeline_goto", json!({ "step": 0 }));
    let at_start = tool(&mut mcp, 10, "eval_form", json!({ "code": "*balance*" }));
    assert_eq!(at_start["result"], "100");

    // 5. Span-preserving patch_sexp produces exact patched source cleanly
    let patched = tool(
        &mut mcp,
        11,
        "patch_sexp",
        json!({
            "source": initial_source,
            "target_name": "apply-ledger",
            "replacement": r#"(defun apply-ledger (deltas)
  (dolist (d deltas)
    (setq *balance* (+ *balance* d))
    (unless (= *balance* 0) (/ 1000 *balance*)))
  *balance*)"#
        }),
    );
    let patched_src = patched["patched_source"].as_str().unwrap();
    assert!(patched_src.contains("(defparameter *balance* 100)"));
    assert!(patched_src.contains("(unless (= *balance* 0)"));

    // 6. Speculative fork-and-replay fixes execution & shows exact first divergence; commit_branch commits
    let replay = tool(
        &mut mcp,
        12,
        "timeline_fork_and_replay",
        json!({
            "patch_code": r#"(defun apply-ledger (deltas)
  (dolist (d deltas)
    (setq *balance* (+ *balance* d))
    (unless (= *balance* 0) (/ 1000 *balance*)))
  *balance*)"#,
            "branch_name": "guard-zero-balance"
        }),
    );
    assert!(replay["original_error"].is_string());
    assert!(replay["patched_error"].is_null());
    assert_eq!(replay["patched_result"], "50");
    assert!(replay["first_divergence_step"].is_u64());

    tool(&mut mcp, 13, "commit_branch", json!({ "branch_id": "guard-zero-balance" }));
    let verify_live = tool(
        &mut mcp,
        14,
        "eval_form",
        json!({ "code": "(progn (setq *balance* 100) (apply-ledger '(30 -130 50)))" }),
    );
    assert_eq!(verify_live["status"], "OK");
    assert_eq!(verify_live["result"], "50");

    // 7. Lint, contract verification, symbol introspection, and xref in the same session
    let lint = tool(
        &mut mcp,
        15,
        "lint_and_fix",
        json!({
            "code": "(defun ok-check (x) (if (> x 0) (progn (+ x 1)) nil))",
            "fix": true
        }),
    );
    assert!(lint["fixed_code"].as_str().unwrap().contains("WHEN"));

    let contract = tool(
        &mut mcp,
        16,
        "verify_contract",
        json!({ "function": "apply-ledger", "arg_types": ["list"], "property": "integerp" }),
    );
    assert!(contract["status"].is_string());

    let intro = tool(
        &mut mcp,
        17,
        "introspect_symbol",
        json!({ "symbol": "APPLY-LEDGER" }),
    );
    assert_eq!(intro["symbol"], "APPLY-LEDGER");

    let xr = tool(
        &mut mcp,
        18,
        "xref",
        json!({ "symbol": "*BALANCE*", "kind": "who_sets" }),
    );
    assert!(xr["result"].is_array() || xr["result"].is_string());

    let elapsed = started.elapsed();
    assert!(
        elapsed.as_millis() < 500,
        "Expected full autonomous MCP debugging workflow < 500ms, took {:?}",
        elapsed
    );
}
