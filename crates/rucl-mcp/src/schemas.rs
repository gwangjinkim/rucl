//! JSON Schema definitions for RUCL's 25 Model Context Protocol (MCP 2.0) tools
//! and resource descriptors.

use serde_json::{Value, json};

pub fn mcp_tools_list() -> Value {
    json!([
        {
            "name": "eval_form",
            "description": "Evaluate Common Lisp code inside a fuel-bounded sandbox with automatic debug-session capture on unhandled errors.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Common Lisp form(s) to evaluate" },
                    "max_steps": { "type": "integer", "description": "Optional instruction fuel budget (default 500000)" },
                    "commit": { "type": "boolean", "description": "Commit world mutations on success (default true)" },
                    "capture_debug_session": { "type": "boolean", "description": "Capture interactive backtrace/locals/restarts on unhandled error (default true)" }
                },
                "required": ["code"]
            }
        },
        {
            "name": "trace_record",
            "description": "Execute Common Lisp code with full deterministic time-travel recording (calls, returns, variable writes, heap mutations, stdout, conditions).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Common Lisp form(s) to record" }
                },
                "required": ["code"]
            }
        },
        {
            "name": "timeline_summary",
            "description": "Inspect summary statistics and recent events of the active time-travel recording.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "Optional max events to include around cursor (default 50)" },
                    "offset": { "type": "integer", "description": "Optional starting event offset" }
                }
            }
        },
        {
            "name": "timeline_goto",
            "description": "Deterministically time-travel the live VM to exact recorded step N (0..=total_steps).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "step": { "type": "integer", "description": "Target step number (0 = initial pre-eval state)" }
                },
                "required": ["step"]
            }
        },
        {
            "name": "timeline_step_back",
            "description": "Step backward along the active time-travel timeline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": { "type": "integer", "description": "Number of events to step back (default 1)" },
                    "over": { "type": "boolean", "description": "Step back over an entire call frame if true" },
                    "out": { "type": "boolean", "description": "Step back out of the enclosing call frame if true" }
                }
            }
        },
        {
            "name": "timeline_step_forward",
            "description": "Step forward along the active time-travel timeline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": { "type": "integer", "description": "Number of events to step forward (default 1)" },
                    "over": { "type": "boolean", "description": "Step forward over an entire call frame if true" }
                }
            }
        },
        {
            "name": "timeline_reverse_watch",
            "description": "Reverse watchpoint: find all writes to a variable, slot, cons cell, or hash key up to `from_step` in reverse chronological order.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Variable name, slot name, or heap target substring (case-insensitive)" },
                    "from_step": { "type": "integer", "description": "Optional step upper bound" }
                },
                "required": ["target"]
            }
        },
        {
            "name": "timeline_fork_and_replay",
            "description": "Speculatively fork from step 0, apply a candidate Lisp patch, replay the recorded run without mutating the live VM, and compute the first behavioral divergence and world diff.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "patch_code": { "type": "string", "description": "Candidate Lisp patch to apply before replaying" },
                    "branch_name": { "type": "string", "description": "Optional branch identifier" },
                    "replay_code": { "type": "string", "description": "Optional override expression to replay instead of original recorded form" }
                },
                "required": ["patch_code"]
            }
        },
        {
            "name": "commit_branch",
            "description": "Commit a speculative `timeline_fork_and_replay` branch into the live VM.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "branch_id": { "type": "string" }
                },
                "required": ["branch_id"]
            }
        },
        {
            "name": "discard_branch",
            "description": "Discard a speculative `timeline_fork_and_replay` branch without altering the live VM.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "branch_id": { "type": "string" }
                },
                "required": ["branch_id"]
            }
        },
        {
            "name": "fork_world",
            "description": "Capture a complete, isolated, reusable `VmSnapshot` of the entire VM state (heap, closures, CLOS classes, macros, reader macros).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": { "type": "string" }
                },
                "required": ["snapshot_id"]
            }
        },
        {
            "name": "diff_worlds",
            "description": "Compute structural world differences (changed globals, functions, classes, macros, stdout, allocations) against a saved world snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": { "type": "string" }
                },
                "required": ["snapshot_id"]
            }
        },
        {
            "name": "rollback_world",
            "description": "Restore the entire VM to a saved `fork_world` snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": { "type": "string" }
                },
                "required": ["snapshot_id"]
            }
        },
        {
            "name": "commit_world",
            "description": "Drop a saved `fork_world` snapshot while keeping current live VM changes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": { "type": "string" }
                },
                "required": ["snapshot_id"]
            }
        },
        {
            "name": "debug_backtrace",
            "description": "Inspect call frames captured in an interactive `RecordedDebugSession`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" }
                },
                "required": ["session_id"]
            }
        },
        {
            "name": "debug_frame_locals",
            "description": "Inspect local variable bindings for frame `frame_index` in a `RecordedDebugSession`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "frame_index": { "type": "integer", "description": "0-based frame index (default 0)" }
                },
                "required": ["session_id"]
            }
        },
        {
            "name": "debug_eval_in_frame",
            "description": "Evaluate an expression in the captured lexical environment and error-site VM state of a debug frame.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "frame_index": { "type": "integer" },
                    "code": { "type": "string" }
                },
                "required": ["session_id", "code"]
            }
        },
        {
            "name": "debug_invoke_restart",
            "description": "Resume from a `RecordedDebugSession` by invoking a named or indexed restart (e.g. USE-VALUE) from the pre-error snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string" },
                    "restart": { "type": ["string", "integer"] },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Lisp argument expressions passed to the restart"
                    }
                },
                "required": ["session_id", "restart"]
            }
        },
        {
            "name": "introspect_symbol",
            "description": "Query a symbol's binding, function kind, lambda-list signature, special flag, and docstring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "xref",
            "description": "Query cross-references (`who_calls`, `who_references`, `who_sets`, `who_macroexpands`, `find_definition`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "kind": {
                        "type": "string",
                        "enum": ["who_calls", "who_references", "who_sets", "who_macroexpands", "find_definition"]
                    }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "macroexpand",
            "description": "Expand macros in a Common Lisp form (`once: true` for macroexpand-1, `false` for full macroexpand).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string" },
                    "once": { "type": "boolean" }
                },
                "required": ["code"]
            }
        },
        {
            "name": "disassemble",
            "description": "Disassemble a compiled or closured Lisp function into RUCL Tier-1 bytecode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "patch_sexp",
            "description": "Structurally replace or append a top-level defining form (`defun`/`defmacro`/`defclass`/`defstruct`/`defvar`/`defparameter`) by symbol name using exact byte spans, preserving all surrounding comments and formatting verbatim.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string" },
                    "target_name": { "type": "string" },
                    "replacement": { "type": "string" }
                },
                "required": ["source", "target_name", "replacement"]
            }
        },
        {
            "name": "lint_and_fix",
            "description": "Run `rucll` static + live-VM symbol/arity diagnostics (`L006`/`L007`) and optional deterministic S-expression auto-fixes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string" },
                    "fix": { "type": "boolean" }
                },
                "required": ["code"]
            }
        },
        {
            "name": "verify_contract",
            "description": "Type-directed sandboxed micro-fuzzer testing boundary fixnums, bignums, ratios, floats, strings, lists, and vectors against errors and an optional Lisp property predicate.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "function": { "type": "string" },
                    "arg_types": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Per-argument domains: integer | number | string | list | vector | any"
                    },
                    "property": {
                        "type": "string",
                        "description": "Optional 1-arg predicate symbol or lambda expression tested against return value"
                    }
                },
                "required": ["function"]
            }
        }
    ])
}

pub fn mcp_resources_list() -> Value {
    json!([
        {
            "uri": "rucl://image/summary",
            "name": "RUCL Image Summary",
            "description": "Live package counts, symbols, classes, generic functions, and cons arena usage",
            "mimeType": "application/json"
        },
        {
            "uri": "rucl://timeline/summary",
            "name": "Active Time-Travel Timeline Summary",
            "description": "Cursor step, total steps, event counts, and outcome of the active timeline recording",
            "mimeType": "application/json"
        },
        {
            "uri": "rucl://debug/session",
            "name": "Latest Debug Session",
            "description": "Latest captured error debug session frames, condition, and restarts",
            "mimeType": "application/json"
        }
    ])
}
