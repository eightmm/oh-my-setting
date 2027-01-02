//! Real-binary MCP stdio server tests against fake provider CLIs.
use crate::rig::Rig;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Stdio},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    rows: Receiver<Value>,
    next: u64,
    cwd: String,
}

impl McpClient {
    fn start(rig: &Rig) -> Self {
        let mut child = rig
            .command()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (tx, rows) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let row: Value =
                    serde_json::from_str(&line).unwrap_or_else(|_| panic!("mcp stdout: {line}"));
                if tx.send(row).is_err() {
                    return;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            rows,
            next: 1,
            cwd: rig.repo.display().to_string(),
        }
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn raw_call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let reply = self
            .rows
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|e| panic!("timeout waiting for {method}: {e}"));
        assert_eq!(reply["id"], json!(id), "unexpected reply: {reply}");
        reply
    }

    fn init(&mut self) -> Value {
        let reply = self.raw_call(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "it", "version": "1.0"}
            }),
        );
        self.notify("notifications/initialized", json!({}));
        reply["result"].clone()
    }

    fn tool(&mut self, name: &str, args: Value) -> (bool, Value) {
        let reply = self.raw_call("tools/call", json!({"name": name, "arguments": args}));
        assert!(reply.get("error").is_none(), "rpc error: {reply}");
        let result = &reply["result"];
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap_or("");
        let parsed = if is_error {
            Value::String(text.to_string())
        } else {
            serde_json::from_str(text).unwrap_or_else(|e| panic!("bad tool json: {e}: {text}"))
        };
        (is_error, parsed)
    }

    fn finish(mut self) -> std::process::ExitStatus {
        self.stdin.take();
        self.child.wait().unwrap()
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn handshake_notifications_errors_and_eof() {
    let rig = Rig::new();
    let mut c = McpClient::start(&rig);

    // Fragmented JSON, blank rows and a bad frame must not swallow the next ID.
    let input = c.stdin.as_mut().unwrap();
    input
        .write_all(b" \n{bad}\r\n{\"jsonrpc\":\"2.0\",\"id\":")
        .unwrap();
    input.write_all(b"\"x\",\"method\":\"ping\"}\n").unwrap();
    input.write_all(&vec![b'x'; 4 * 1024 * 1024 + 1]).unwrap();
    input.write_all(b"\n\n").unwrap();
    let next = || c.rows.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(next()["error"]["message"], "parse error");
    assert_eq!(next()["id"], "x");
    assert_eq!(next()["error"]["message"], "message too large");

    // Must initialize first.
    let pre = c.raw_call("tools/list", json!({}));
    assert_eq!(pre["error"]["code"], json!(-32600));

    // Notification produces no reply.
    c.notify("notifications/ping", json!({}));

    let init = c.init();
    assert_eq!(init["protocolVersion"], json!("2025-03-26"));
    assert_eq!(init["serverInfo"]["name"], json!("oms"));

    let ping = c.raw_call("ping", json!({}));
    assert_eq!(ping["result"], json!({}));

    let unknown = c.raw_call("no/such/method", json!({}));
    assert_eq!(unknown["error"]["code"], json!(-32601));

    let list = c.raw_call("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "oms_agents",
            "oms_team",
            "oms_status",
            "oms_memory",
            "oms_changes",
            "oms_schedule",
            "oms_board"
        ]
    );

    let bad_tool = c.raw_call("tools/call", json!({"name": "nope", "arguments": {}}));
    assert_eq!(bad_tool["error"]["code"], json!(-32602));

    let status = c.finish();
    assert!(status.success(), "expected clean EOF exit, got {status}");
}

#[test]
fn agents_ask_write_verify_job_result_verdict_and_billing_guard() {
    let rig = Rig::new();
    rig.config(
        "[accounts.paid-api]\nprovider = \"claude\"\nkey_env = \"WORK_ANTHROPIC_KEY\"\nmetered = true\n",
    );
    let mut c = McpClient::start(&rig);
    c.init();
    let cwd = c.cwd.clone();

    // Ask (sync wait).
    let (err, ask) = c.tool(
        "oms_agents",
        json!({"action": "ask", "task": "check a.txt", "cwd": cwd}),
    );
    assert!(!err, "{ask}");
    assert_eq!(ask["run"]["status"], json!("succeeded"));
    assert!(!ask["text"].as_str().unwrap().is_empty());

    // Write delegate edits an isolated copy; checkout stays untouched.
    let (err, write) = c.tool(
        "oms_agents",
        json!({"action": "delegate", "write": true, "task": "FAKE=edit change it", "cwd": cwd}),
    );
    assert!(!err, "{write}");
    assert_eq!(write["run"]["status"], json!("succeeded"));
    let write_id = write["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(rig.read("repo/a.txt"), "hello\n");

    // Independent verify of that write run.
    let (err, verified) = c.tool(
        "oms_agents",
        json!({"action": "verify", "of": write_id, "task": "verify change", "cwd": cwd}),
    );
    assert!(!err, "{verified}");
    assert_eq!(verified["run"]["status"], json!("succeeded"));
    assert_ne!(verified["run"]["provider"], write["run"]["provider"]);

    // Verdict recorded via result action.
    let (err, judged) = c.tool(
        "oms_agents",
        json!({"action": "result", "id": write_id, "verdict": "accepted"}),
    );
    assert!(!err, "{judged}");
    assert_eq!(judged["verdict_recorded"], json!("accepted"));

    // Read-only patch view via result action.
    let (err, patch) = c.tool(
        "oms_agents",
        json!({"action": "result", "id": write_id, "patch": true}),
    );
    assert!(!err, "{patch}");
    assert!(patch["text"].as_str().unwrap().contains("changed"));

    // Tracked job: pass and code failure.
    let (err, job_ok) = c.tool(
        "oms_agents",
        json!({"action": "job", "command": "echo mcp-ok", "cwd": cwd}),
    );
    assert!(!err, "{job_ok}");
    assert_eq!(job_ok["run"]["status"], json!("succeeded"));
    assert!(job_ok["text"].as_str().unwrap().contains("mcp-ok"));

    let (err, job_fail) = c.tool(
        "oms_agents",
        json!({
            "action": "job",
            "command": "echo 'error[E0308]: mismatched types' >&2; exit 1",
            "cwd": cwd
        }),
    );
    assert!(!err, "{job_fail}");
    assert_eq!(job_fail["run"]["status"], json!("failed"));
    assert_eq!(job_fail["run"]["failure_cause"]["cause"], json!("code"));

    // Async start + list + cancel on hanging worker.
    let (err, async_run) = c.tool(
        "oms_agents",
        json!({"action": "ask", "task": "FAKE=hang wait", "cwd": cwd, "wait": false}),
    );
    assert!(!err, "{async_run}");
    let hang_id = async_run["run"]["id"].as_str().unwrap().to_string();

    let (err, listed) = c.tool("oms_agents", json!({"action": "list", "cwd": cwd}));
    assert!(!err, "{listed}");
    assert!(
        listed["runs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == json!(hang_id))
    );

    let (err, cancelled) = c.tool("oms_agents", json!({"action": "cancel", "id": hang_id}));
    assert!(!err, "{cancelled}");
    let (err, settled) = c.tool(
        "oms_agents",
        json!({"action": "result", "id": hang_id, "wait": true}),
    );
    assert!(!err, "{settled}");
    assert_eq!(settled["run"]["status"], json!("cancelled"));

    // Billing guard: MCP never auto-consents to metered accounts.
    let (err, msg) = c.tool(
        "oms_agents",
        json!({"action": "ask", "provider": "paid-api", "task": "nope", "cwd": cwd}),
    );
    assert!(err, "expected metered refusal, got {msg}");
}

#[test]
fn agents_steer_live_claude_worker() {
    let rig = Rig::new();
    let mut c = McpClient::start(&rig);
    c.init();
    let cwd = c.cwd.clone();

    let (err, started) = c.tool(
        "oms_agents",
        json!({
            "action": "ask",
            "provider": "claude",
            "task": "FAKE=steer start",
            "cwd": cwd,
            "wait": false
        }),
    );
    assert!(!err, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();

    // Wait until the fake Claude worker is actively waiting on stdin (`at work`).
    let mut ready = false;
    for _ in 0..100 {
        let (err, cur) = c.tool("oms_agents", json!({"action": "result", "id": id}));
        assert!(!err, "{cur}");
        if cur["run"]["activity"] == json!("at work") {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "worker never reached 'at work'");

    let (err, steered) = c.tool(
        "oms_agents",
        json!({"action": "steer", "id": id, "text": "look at line 2", "key": "k1"}),
    );
    assert!(!err, "{steered}");
    assert_eq!(steered["delivery"], json!("acknowledged"), "{steered}");

    let (err, done) = c.tool(
        "oms_agents",
        json!({"action": "result", "id": id, "wait": true}),
    );
    assert!(!err, "{done}");
    assert_eq!(done["run"]["status"], json!("succeeded"));
    assert_eq!(done["run"]["summary"], json!("heard it"));
}

#[test]
fn team_status_memory_changes_and_schedule() {
    let rig = Rig::new();
    let mut c = McpClient::start(&rig);
    c.init();
    let cwd = c.cwd.clone();

    // Status queries.
    for about in [
        "providers",
        "models",
        "routes",
        "usage",
        "projects",
        "machines",
    ] {
        let (err, out) = c.tool("oms_status", json!({"about": about, "cwd": cwd}));
        assert!(!err, "status {about}: {out}");
    }

    // Independent multi-account comparison.
    let (err, indep) = c.tool(
        "oms_team",
        json!({
            "action": "independent",
            "task": "compare",
            "accounts": ["codex", "claude"],
            "cwd": cwd
        }),
    );
    assert!(!err, "{indep}");
    assert_eq!(indep["group"]["status"], json!("done"));
    assert_eq!(indep["runs"].as_array().unwrap().len(), 2);

    // Parallel scoped batch.
    let (err, batch) = c.tool(
        "oms_team",
        json!({
            "action": "batch",
            "task": "two parts",
            "cwd": cwd,
            "parts": [
                {"task": "FAKE=put PUT=p1.txt", "scope": ["p1.txt"]},
                {"task": "FAKE=put PUT=p2.txt", "scope": ["p2.txt"]}
            ]
        }),
    );
    assert!(!err, "{batch}");
    assert_eq!(batch["group"]["status"], json!("done"));
    assert!(!batch["group"]["combined"]["patch"].is_null());

    // Memory save -> recall -> forget, plus refusals.
    let (err, saved) = c.tool(
        "oms_memory",
        json!({"action": "save", "content": "project builds with cargo locked", "cwd": cwd}),
    );
    assert!(!err, "{saved}");
    let note_id = saved["entry"]["id"].as_str().unwrap().to_string();

    let (err, recalled) = c.tool(
        "oms_memory",
        json!({"action": "recall", "query": "cargo locked", "cwd": cwd}),
    );
    assert!(!err, "{recalled}");
    assert_eq!(recalled["entries"].as_array().unwrap().len(), 1);

    let (err, forgot) = c.tool(
        "oms_memory",
        json!({"action": "forget", "id": note_id, "cwd": cwd}),
    );
    assert!(!err, "{forgot}");
    assert_eq!(forgot["entry"]["status"], json!("obsolete"));

    let (err, bad_scope) = c.tool(
        "oms_memory",
        json!({"action": "save", "scope": "user", "content": "global pref", "cwd": cwd}),
    );
    assert!(err, "expected user scope refusal, got {bad_scope}");

    let (err, bad_secret) = c.tool(
        "oms_memory",
        json!({"action": "save", "content": "token sk-1234567890abcdef1234567890", "cwd": cwd}),
    );
    assert!(err, "expected secret refusal, got {bad_secret}");

    // Changes list & show (read-only).
    let (err, write) = c.tool(
        "oms_agents",
        json!({"action": "delegate", "write": true, "task": "FAKE=edit change it", "cwd": cwd}),
    );
    assert!(!err, "{write}");
    let write_id = write["run"]["id"].as_str().unwrap().to_string();

    let (err, list) = c.tool("oms_changes", json!({"action": "list", "cwd": cwd}));
    assert!(!err, "{list}");

    let (err, shown) = c.tool(
        "oms_changes",
        json!({"action": "show", "id": write_id, "cwd": cwd}),
    );
    assert!(!err, "{shown}");
    assert!(shown["text"].as_str().unwrap().contains("changed"));

    // Recheck rejects invalid IDs; runs full isolated sandbox check when bwrap works.
    let (err, bad_recheck) = c.tool(
        "oms_changes",
        json!({"action": "recheck", "id": "not-a-run", "command": "true", "cwd": cwd}),
    );
    assert!(err, "expected invalid recheck refusal, got {bad_recheck}");
    if crate::rig::boundary() {
        let (err, rechecked) = c.tool(
            "oms_changes",
            json!({
                "action": "recheck",
                "id": write_id,
                "command": "grep -q changed a.txt",
                "cwd": cwd
            }),
        );
        assert!(!err, "{rechecked}");
        assert_eq!(rechecked["verified"]["passed"], json!(true));
        assert_eq!(rig.read("repo/a.txt"), "hello\n");
    }

    // Schedule add (one-shot read-only) -> list -> cancel, plus recurring refusal.
    let (err, added) = c.tool(
        "oms_schedule",
        json!({"action": "add", "task": "check later", "in_minutes": 60, "cwd": cwd}),
    );
    assert!(!err, "{added}");
    let sid = added["schedule"]["id"].as_str().unwrap().to_string();
    let (err, missing) = c.tool(
        "oms_schedule",
        json!({"action":"add", "task":"follow", "after_run":"rmissing", "cwd":cwd}),
    );
    assert!(
        err && missing.as_str().unwrap().contains("no run `rmissing`"),
        "{missing}"
    );

    let (err, slist) = c.tool("oms_schedule", json!({"action": "list", "cwd": cwd}));
    assert!(!err, "{slist}");
    assert!(
        slist["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == json!(sid))
    );

    let (err, scancel) = c.tool("oms_schedule", json!({"action": "cancel", "id": sid}));
    assert!(!err, "{scancel}");
    assert_eq!(scancel["schedule"]["state"], json!("cancelled"));

    let (err, recur) = c.tool(
        "oms_schedule",
        json!({"action": "add", "task": "repeat", "every_minutes": 10, "cwd": cwd}),
    );
    assert!(err, "expected recurring refusal, got {recur}");
}

#[test]
fn arguments_are_met_or_refused_and_a_long_output_can_be_read_whole() {
    let rig = Rig::new();
    let mut mcp = McpClient::start(&rig);
    mcp.init();
    for (args, why) in [
        (
            json!({"action": "ask", "task": "hello", "provider": 5}),
            "`provider`",
        ),
        (
            json!({"action": "delegate", "task": "hello", "write": "true"}),
            "`write`",
        ),
        (
            json!({"action": "ask", "task": "hello", "provder": "codex"}),
            "`provder`",
        ),
        (
            json!({"action": "job", "command": "true", "timeout_secs": "5"}),
            "`timeout_secs`",
        ),
    ] {
        let reply = mcp.raw_call(
            "tools/call",
            json!({"name": "oms_agents", "arguments": args}),
        );
        assert_eq!(reply["result"]["isError"], json!(true), "{args}: {reply}");
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(why),
            "{reply}"
        );
    }
    assert_eq!(rig.read("calls"), "", "nothing was started");

    let (_, job) = mcp.tool(
        "oms_agents",
        json!({"action": "job", "command": "seq 1 12000", "cwd": mcp.cwd}),
    );
    assert!(
        job["text"].as_str().unwrap().trim_end().ends_with("12000"),
        "{job}"
    );
    assert!(job["truncated_bytes"].as_u64().unwrap() > 0);
    let (id, mut at, mut all) = (job["run"]["id"].clone(), 0, String::new());
    loop {
        let (_, page) = mcp.tool(
            "oms_agents",
            json!({"action": "result", "id": id, "transcript": true, "offset": at}),
        );
        let next = page["next_offset"].as_u64().unwrap();
        all += page["text"].as_str().unwrap();
        if next == at {
            break;
        }
        at = next;
    }
    let seen: std::collections::HashSet<_> = all.lines().collect();
    assert!((1..=12000).all(|n| seen.contains(n.to_string().as_str())));
    mcp.finish();
}

#[test]
fn board_shared_across_mcp_and_cli_with_conflicts_and_cleanup() {
    let rig = Rig::new();
    let mut a = McpClient::start(&rig);
    let mut b = McpClient::start(&rig);
    a.init();
    b.init();
    let cwd = a.cwd.clone();

    let (err, posted) = a.tool(
        "oms_board",
        json!({
            "action": "post",
            "cwd": cwd,
            "program": "claude",
            "target": "codex",
            "text": "working on api",
            "label": "api",
        }),
    );
    assert!(!err, "{posted}");

    let (err, claim_a) = a.tool(
        "oms_board",
        json!({
            "action": "claim",
            "cwd": cwd,
            "program": "claude",
            "label": "api",
            "files": ["src/a.rs"],
        }),
    );
    assert!(!err, "{claim_a}");
    assert_eq!(claim_a["conflicts"], json!([]));

    let (err, read_b) = b.tool("oms_board", json!({"action": "read", "cwd": cwd}));
    assert!(!err, "{read_b}");
    assert_eq!(read_b["posts"][0]["text"], json!("working on api"));
    assert_eq!(read_b["posts"][0]["program"], json!("claude"));
    assert_eq!(read_b["claims"][0]["path"], json!("src/a.rs"));
    assert!(
        read_b["participants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["program"] == "claude")
    );

    let (err, claim_b) = b.tool(
        "oms_board",
        json!({
            "action": "claim",
            "cwd": cwd,
            "program": "codex",
            "files": ["src/a.rs"],
        }),
    );
    assert!(!err, "{claim_b}");
    let conflicts = claim_b["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{claim_b}");
    assert_eq!(conflicts[0]["path"], json!("src/a.rs"));
    assert_eq!(conflicts[0]["program"], json!("claude"));

    let cli_post = rig.json(&["board", "post", "--to", "pi", "--as", "agy", "cli handoff"]);
    assert_eq!(cli_post["posts_count"], json!(2));
    let cli_show = rig.json(&["board", "show"]);
    assert_eq!(cli_show["posts"].as_array().unwrap().len(), 2);
    assert_eq!(cli_show["claims"].as_array().unwrap().len(), 2);

    let (err, secret_refused) = b.tool(
        "oms_board",
        json!({
            "action": "post",
            "cwd": cwd,
            "text": format!("sk-ant-api03-{}", "x".repeat(40)),
        }),
    );
    assert!(err, "secret text should be rejected: {secret_refused}");

    // Closing MCP client A automatically releases A's claims.
    assert!(a.finish().success());
    let (err, after) = b.tool("oms_board", json!({"action": "read", "cwd": cwd}));
    assert!(!err, "{after}");
    assert_eq!(after["conflicts"], json!([]));
    assert_eq!(after["claims"].as_array().unwrap().len(), 1);
    assert_eq!(after["claims"][0]["program"], json!("codex"));
    assert!(b.finish().success());
}

#[test]
fn mcp_infers_board_program_and_label_from_client_info() {
    let rig = Rig::new();
    let cases = [
        ("claude-code", "claude"),
        ("codex-cli", "codex"),
        ("antigravity", "agy"),
        ("mystery-editor", "cli"),
    ];
    for (client_name, expected_program) in cases {
        let mut c = McpClient::start(&rig);
        let reply = c.raw_call(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": client_name, "version": "1.0"}
            }),
        );
        assert!(reply.get("error").is_none(), "{reply}");
        c.notify("notifications/initialized", json!({}));
        let cwd = c.cwd.clone();
        let (err, posted) = c.tool(
            "oms_board",
            json!({
                "action": "post",
                "cwd": cwd,
                "text": format!("hello from {client_name}"),
            }),
        );
        assert!(!err, "{posted}");
        let (err, claimed) = c.tool(
            "oms_board",
            json!({
                "action": "claim",
                "cwd": cwd,
                "files": [format!("src/{expected_program}.rs")],
            }),
        );
        assert!(!err, "{claimed}");
        let (err, read) = c.tool("oms_board", json!({"action": "read", "cwd": cwd}));
        assert!(!err, "{read}");
        assert!(read["posts"].as_array().unwrap().iter().any(|p| {
            p["text"] == format!("hello from {client_name}") && p["program"] == expected_program
        }));
        let claim = read["claims"]
            .as_array()
            .unwrap()
            .iter()
            .find(|cl| cl["path"] == format!("src/{expected_program}.rs"))
            .unwrap_or_else(|| panic!("missing claim for {client_name}: {read}"));
        assert_eq!(claim["program"], json!(expected_program));
        assert_eq!(claim["label"], json!(client_name));

        // Explicit program/label override the inferred client identity.
        if client_name == "claude-code" {
            let (err, overridden) = c.tool(
                "oms_board",
                json!({
                    "action": "post",
                    "cwd": cwd,
                    "program": "codex",
                    "label": "override",
                    "text": "explicit override",
                }),
            );
            assert!(!err, "{overridden}");
            let (err, read2) = c.tool("oms_board", json!({"action": "read", "cwd": cwd}));
            assert!(!err, "{read2}");
            assert!(
                read2["posts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["text"] == "explicit override" && p["program"] == "codex")
            );
        }
        assert!(c.finish().success());
    }
}
