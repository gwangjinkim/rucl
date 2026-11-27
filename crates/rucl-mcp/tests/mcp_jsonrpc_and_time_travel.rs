use rucl_mcp::McpServer;
use serde_json::{Value, json};

#[allow(clippy::needless_pass_by_value)]
fn call_rpc(mcp: &mut McpServer, id: u64, method: &str, params: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    });
    let raw = mcp
        .handle_jsonrpc_message(&req.to_string())
        .expect("JSON-RPC request with id must return a response");
    serde_json::from_str(&raw).expect("valid JSON-RPC response")
}

#[allow(clippy::needless_pass_by_value)]
fn call_tool(mcp: &mut McpServer, id: u64, name: &str, args: Value) -> Value {
    let resp = call_rpc(
        mcp,
        id,
        "tools/call",
        json!({
            "name": name,
            "arguments": args
        }),
    );
    assert!(
        resp.get("error").is_none(),
        "unexpected JSON-RPC error for tool {name}: {resp}"
    );
    let result = &resp["result"];
    if let Some(structured) = result.get("structuredContent") {
        return structured.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tool content text");
    serde_json::from_str(text).expect("structured JSON in tool text")
}

#[test]
fn test_mcp_jsonrpc_handshake_tools_and_resources() {
    let mut mcp = McpServer::new();

    let init = call_rpc(
        &mut mcp,
        1,
        "initialize",
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "test-agent", "version": "1.0" }
        }),
    );
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "rucl-mcp");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());

    // Notification returns None (no response sent over wire)
    let notif = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(mcp.handle_jsonrpc_message(&notif.to_string()).is_none());

    let ping = call_rpc(&mut mcp, 2, "ping", json!({}));
    assert!(ping["result"].is_object());

    let tools = call_rpc(&mut mcp, 3, "tools/list", json!({}));
    let list = tools["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = list.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in [
        "eval_form",
        "trace_record",
        "timeline_summary",
        "timeline_goto",
        "timeline_step_back",
        "timeline_step_forward",
        "timeline_reverse_watch",
        "timeline_fork_and_replay",
        "commit_branch",
        "discard_branch",
        "fork_world",
        "diff_worlds",
        "rollback_world",
        "commit_world",
        "debug_backtrace",
        "debug_frame_locals",
        "debug_eval_in_frame",
        "debug_invoke_restart",
        "introspect_symbol",
        "xref",
        "macroexpand",
        "disassemble",
        "patch_sexp",
        "lint_and_fix",
        "verify_contract",
    ] {
        assert!(names.contains(&expected), "missing MCP tool `{expected}`");
    }

    let res_list = call_rpc(&mut mcp, 4, "resources/list", json!({}));
    let uris: Vec<&str> = res_list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(uris.contains(&"rucl://image/summary"));
    assert!(uris.contains(&"rucl://timeline/summary"));
    assert!(uris.contains(&"rucl://debug/session"));

    let img_res = call_rpc(
        &mut mcp,
        5,
        "resources/read",
        json!({ "uri": "rucl://image/summary" }),
    );
    assert!(
        img_res["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("packages")
    );
}

#[test]
fn test_mcp_autonomous_agent_time_travel_debug_and_fix_loop() {
    let mut mcp = McpServer::new();

    call_tool(
        &mut mcp,
        1,
        "eval_form",
        json!({
            "code": r#"
                (defparameter *running-sum* 0)
                (defun charge-batch (xs)
                  (dolist (x xs)
                    (setq *running-sum* (+ *running-sum* x))
                    (/ 100 (- x 5)))
                  *running-sum*)
            "#
        }),
    );

    // Record failing execution -> fails when x = 5!
    let rec = call_tool(
        &mut mcp,
        2,
        "trace_record",
        json!({ "code": "(charge-batch '(1 2 5 10))" }),
    );
    assert!(
        rec["error"].as_str().is_some(),
        "expected failure recorded: {rec}"
    );
    assert!(rec["total_steps"].as_u64().unwrap() >= 4);

    // Reverse watchpoint locates every write to *RUNNING-SUM* newest-first
    let watch = call_tool(
        &mut mcp,
        3,
        "timeline_reverse_watch",
        json!({ "target": "*RUNNING-SUM*" }),
    );
    let hits = watch["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 3, "expected 3 writes (0->1, 1->3, 3->8): {watch}");
    assert_eq!(hits[0]["new_val"], "8");

    // Step backward & goto step 0 -> *running-sum* goes back to 0!
    call_tool(&mut mcp, 4, "timeline_goto", json!({ "step": 0 }));
    let at_zero = call_tool(&mut mcp, 5, "eval_form", json!({ "code": "*running-sum*" }));
    assert_eq!(at_zero["result"], "0");

    // Step forward cleanly to first write
    let first_write_step = hits[2]["step"].as_u64().unwrap();
    call_tool(&mut mcp, 6, "timeline_goto", json!({ "step": first_write_step }));
    let at_first = call_tool(&mut mcp, 7, "eval_form", json!({ "code": "*running-sum*" }));
    assert_eq!(at_first["result"], "1");

    // Speculatively fork-and-replay a candidate fix without mutating live VM
    let cmp = call_tool(
        &mut mcp,
        8,
        "timeline_fork_and_replay",
        json!({
            "patch_code": r#"
                (defun charge-batch (xs)
                  (dolist (x xs)
                    (setq *running-sum* (+ *running-sum* x))
                    (unless (= x 5) (/ 100 (- x 5))))
                  *running-sum*)
            "#,
            "branch_name": "skip-5"
        }),
    );
    assert!(cmp["original_error"].is_string());
    assert!(cmp["patched_error"].is_null());
    assert_eq!(cmp["patched_result"], "18");
    assert!(cmp["first_divergence_step"].is_u64());

    // Live VM still fails before commit_branch
    let still_buggy = call_tool(
        &mut mcp,
        9,
        "eval_form",
        json!({ "code": "(charge-batch '(5))", "capture_debug_session": false }),
    );
    assert_eq!(still_buggy["status"], "ERROR");

    // Commit branch & verify fix persists!
    call_tool(&mut mcp, 10, "commit_branch", json!({ "branch_id": "skip-5" }));
    let fixed_eval = call_tool(
        &mut mcp,
        11,
        "eval_form",
        json!({ "code": "(charge-batch '(1 2 5 10))" }),
    );
    // 18 from committed post-snapshot + 18 more = 36
    assert_eq!(fixed_eval["status"], "OK");
}

#[test]
fn test_mcp_interactive_error_debug_session_locals_and_restart() {
    let mut mcp = McpServer::new();

    call_tool(
        &mut mcp,
        1,
        "eval_form",
        json!({
            "code": r#"
                (defun compute-with-restart (n)
                  (let ((scaled (* n 2)))
                    (restart-case (/ 10 (- scaled 10))
                      (use-value (v) (+ v 1)))))
            "#
        }),
    );

    let err_res = call_tool(
        &mut mcp,
        2,
        "eval_form",
        json!({ "code": "(compute-with-restart 5)" }),
    );
    assert_eq!(err_res["status"], "ERROR");
    let sid = err_res["debug_session_id"]
        .as_str()
        .expect("debug_session_id returned on error")
        .to_string();

    let bt = call_tool(&mut mcp, 3, "debug_backtrace", json!({ "session_id": sid }));
    let frames = bt["frames"].as_array().unwrap();
    assert_ne!(frames.len(), 0);

    let locals = call_tool(
        &mut mcp,
        4,
        "debug_frame_locals",
        json!({ "session_id": sid, "frame_index": 0 }),
    );
    let vars = locals["locals"].as_array().unwrap();
    assert!(
        vars.iter()
            .any(|v| v["name"] == "SCALED" && v["value"] == "10"),
        "expected SCALED = 10 in locals: {locals}"
    );

    let eval_frame = call_tool(
        &mut mcp,
        5,
        "debug_eval_in_frame",
        json!({
            "session_id": sid,
            "frame_index": 0,
            "code": "(+ scaled n)"
        }),
    );
    assert_eq!(eval_frame["result"], "15");

    let resumed = call_tool(
        &mut mcp,
        6,
        "debug_invoke_restart",
        json!({
            "session_id": sid,
            "restart": "USE-VALUE",
            "args": ["41"]
        }),
    );
    assert_eq!(resumed["status"], "OK");
    assert_eq!(resumed["result"], "42");
}

#[test]
fn test_mcp_fork_diff_rollback_span_patch_lint_fuzz_xref_and_disasm() {
    let mut mcp = McpServer::new();

    call_tool(
        &mut mcp,
        1,
        "eval_form",
        json!({
            "code": r#"
                (defparameter *cfg* :v1)
                (defun stable-add (a b) (+ a b))
                (defun unsafe-div (x) (/ 10 x))
            "#
        }),
    );

    // 1. World fork -> mutate defun & global -> diff -> rollback removes defun!
    call_tool(&mut mcp, 2, "fork_world", json!({ "snapshot_id": "w1" }));
    call_tool(
        &mut mcp,
        3,
        "eval_form",
        json!({ "code": "(progn (setq *cfg* :v2) (defun temp-fn () 99))" }),
    );
    let diff = call_tool(&mut mcp, 4, "diff_worlds", json!({ "snapshot_id": "w1" }));
    assert!(diff["changed_functions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f.as_str().unwrap().contains("TEMP-FN")));
    call_tool(&mut mcp, 5, "rollback_world", json!({ "snapshot_id": "w1" }));
    let gone = call_tool(
        &mut mcp,
        6,
        "eval_form",
        json!({ "code": "(list *cfg* (fboundp 'temp-fn))" }),
    );
    assert_eq!(gone["result"], "(:V1 NIL)");

    // 2. Byte-span-preserving patch_sexp preserves surrounding comments & blank lines verbatim!
    let src_file = "; File header comment\n(defun keep-me (a)\n  ;; inner comment\n  (+ a 1))\n\n#| Keep block comment |#\n(defun target-fn (x) (+ x 2))\n; Trailing comment\n";
    let patched = call_tool(
        &mut mcp,
        7,
        "patch_sexp",
        json!({
            "source": src_file,
            "target_name": "target-fn",
            "replacement": "(defun target-fn (x)\n  (* x 10))"
        }),
    );
    let out_src = patched["patched_source"].as_str().unwrap();
    assert!(out_src.contains("; File header comment\n(defun keep-me (a)\n  ;; inner comment\n  (+ a 1))"));
    assert!(out_src.contains("#| Keep block comment |#"));
    assert!(out_src.contains("; Trailing comment"));
    assert!(out_src.contains("(defun target-fn (x)\n  (* x 10))"));
    assert!(!out_src.contains("(+ x 2)"));

    // 3. Live-VM lint_and_fix detects arity mismatch (L007) AND auto-fixes (if ... (progn ...))
    let linted = call_tool(
        &mut mcp,
        8,
        "lint_and_fix",
        json!({
            "code": "(defun caller (x) (if (> x 0) (progn (stable-add x 1 2)) nil))",
            "fix": true
        }),
    );
    let diags = linted["diagnostics"].as_array().unwrap();
    assert!(diags.iter().any(|d| d["code"] == "L007"));
    assert!(linted["fixed_code"]
        .as_str()
        .unwrap()
        .starts_with("(DEFUN CALLER (X) (WHEN (> X 0)"));

    // 4. verify_contract finds division-by-zero counterexample & verifies safe-square
    let fuzz_bad = call_tool(
        &mut mcp,
        9,
        "verify_contract",
        json!({ "function": "unsafe-div", "arg_types": ["integer"] }),
    );
    assert_eq!(fuzz_bad["status"], "COUNTEREXAMPLE_FOUND");
    let fuzz_good = call_tool(
        &mut mcp,
        10,
        "verify_contract",
        json!({
            "function": "stable-add",
            "arg_types": ["integer", "integer"],
            "property": "integerp"
        }),
    );
    assert_eq!(fuzz_good["status"], "VERIFIED");

    // 5. macroexpand, xref, disassemble
    let mac = call_tool(
        &mut mcp,
        11,
        "macroexpand",
        json!({ "code": "(when t 42)", "once": true }),
    );
    assert!(mac["expanded"].as_str().unwrap().contains("IF"));

    let xr = call_tool(
        &mut mcp,
        12,
        "xref",
        json!({ "symbol": "STABLE-ADD", "kind": "find_definition" }),
    );
    assert!(xr["result"].is_string() || xr["result"].is_array());

    // Compile stable-add and inspect disassemble
    call_tool(&mut mcp, 13, "eval_form", json!({ "code": "(stable-add 1 2)" }));
    let dis = call_tool(&mut mcp, 14, "disassemble", json!({ "symbol": "stable-add" }));
    assert!(dis["disassembly"].as_str().unwrap().contains("STABLE-ADD"));
}
