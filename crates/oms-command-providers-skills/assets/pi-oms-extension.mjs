import { spawn } from "node:child_process";

const oms = process.env.OMS_BIN || "oms";
const maxOutput = 16 * 1024;

function hook(command, payload) {
  const advisory = command === "panel-hook" && payload.hook_event_name !== "UserPromptSubmit";
  return new Promise((resolve) => {
    let child;
    let timer;
    let output = Buffer.alloc(0);
    let settled = false;
    const finish = (ok = false, notice = "") => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(ok ? output.toString("utf8").replace(/\r/g, "").trim() : advisory ? "" : notice);
    };
    try {
      const env = { ...process.env };
      // Stdin is authoritative; an inherited hook payload may belong to a parent.
      delete env.OMS_HOOK_PAYLOAD;
      // Pi panel enrollment belongs to Codex; Claude-shaped fields alone default
      // to Claude in the hook and would withhold this main's room mail.
      env.OMS_HOOK_AGENT = "codex";
      child = spawn(oms, ["harness-hook", command], {
        env, stdio: ["pipe", "pipe", "ignore"], windowsHide: true,
      });
      child.on("error", () => finish());
      child.on("close", (code) => finish(code === 0));
      child.stdin.on("error", () => finish());
      child.stdout.on("data", (chunk) => {
        if (output.length + chunk.length > maxOutput) {
          // Mail may already have advanced its delivery cursor, but remains
          // unacknowledged. Make explicit polling visible instead of partial JSON.
          child.kill();
          finish(false, "[oms room] Hook context exceeded the output limit. Read oms room updates before relying on peer state; delivery is not acknowledgment.");
        } else {
          output = Buffer.concat([output, chunk]);
        }
      });
      timer = setTimeout(() => {
        child.kill();
        finish(false, "[oms room] Hook context timed out. Read oms room updates before relying on peer state; delivery is not acknowledgment.");
      }, advisory ? 300 : 10000);
      child.stdin.end(JSON.stringify(payload));
    } catch {
      if (child) child.kill();
      finish();
    }
  });
}

export default function (pi) {
  const attempt = process.env.OMS_PANEL_MAIN_ATTEMPT;
  const session = attempt ? `oms-pi-${attempt}` : process.env.OMS_SESSION_ID;
  // The peer CLI needs this same address. Do not reuse a parent CLI's
  // thread or guess an address from the transcript or working directory.
  const enabled = () => process.env.OMS_HARNESS_CHILD !== "1"
    && (attempt ? process.env.OMS_PANEL_MAIN_ATTEMPT === attempt
      : process.env.OMS_AGENT === "pi" && process.env.OMS_SESSION_ID === session);
  if (!enabled() || !session || Buffer.byteLength(session) > 512 || /[\p{Cc}]/u.test(session)) return;

  const payload = (event, ctx, fields = {}) => ({
    hook_event_name: event, cwd: ctx.cwd, session_id: session, ...fields,
  });
  let pending = Promise.resolve("");
  let tools = 0;
  let changed = false;
  let restore;
  const enqueue = (command, data) => {
    pending = pending.then(() => hook(command, data)).catch(() => "");
    return pending;
  };

  const resetContext = async (source, ctx) => {
    if (!enabled()) return;
    restore = ["compact", "resume"].includes(source) ? source : undefined;
    changed = Boolean(restore);
    if (attempt) await enqueue("relay-hint", payload("SessionStart", ctx, { source }));
  };
  pi.on("session_start", async (event, ctx) => {
    if (event.reason === "reload") return;
    const source = event.reason === "new" ? "clear"
      : ["resume", "fork"].includes(event.reason) ? "resume" : "startup";
    await resetContext(source, ctx);
  });
  pi.on("session_compact", async (_event, ctx) => {
    await resetContext("compact", ctx);
  });
  pi.on("before_agent_start", async (event, ctx) => {
    if (!enabled()) return;
    const data = attempt ? payload("UserPromptSubmit", ctx, { prompt: event.prompt })
      : restore ? payload("SessionStart", ctx, { source: restore }) : payload("PiContext", ctx);
    changed = false;
    restore = undefined;
    const content = await enqueue("panel-hook", data);
    if (content) return { message: { customType: "oms-room", content, display: false } };
  });

  const record = (ctx, fields) => {
    tools++;
    void enqueue("panel-hook", payload("PostToolUse", ctx, fields))
      .finally(() => { tools--; });
  };
  pi.on("tool_result", (event, ctx) => {
    if (!enabled() || ctx.signal?.aborted || event.parentToolCallId || tools >= 8) return;
    const { toolName, toolCallId, isError } = event;
    if (typeof toolCallId !== "string" || !toolCallId || toolCallId.length > 512) return;
    if (toolName === "bash") {
      const command = event.input?.command;
      const exit = event.structuredContent?.exit_code;
      // Missing structured status (including older Pi or cancellation) is
      // not evidence of a command failure. Never forward the command output.
      if (typeof command !== "string" || !command || Buffer.byteLength(command) > 4096
        || !Number.isInteger(exit) || exit < 0 || exit > 255 || isError !== (exit !== 0)) return;
      record(ctx, { tool_name: "Bash", tool_use_id: toolCallId,
        tool_input: { command }, tool_response: { exit_code: exit } });
    } else if ((toolName === "edit" || toolName === "write") && isError === false) {
      record(ctx, { tool_name: toolName === "edit" ? "Edit" : "Write", tool_use_id: toolCallId });
    }
  });
  pi.on("tool_execution_end", (event, ctx) => {
    if (!enabled() || event.parentToolCallId) return;
    changed = true;
    // Structured observations already refresh activity. Coalesce other tools.
    if (attempt && !tools) record(ctx, { tool_name: event.toolName });
  });
  // This is a request Pi already chose to make. The custom message appears
  // in this request only and never initiates an inference or changes history.
  pi.on("context", async (event, ctx) => {
    if (!enabled() || !changed || ctx.signal?.aborted || !Array.isArray(event.messages)) return;
    const data = restore ? payload("SessionStart", ctx, { source: restore }) : payload("PiContext", ctx);
    changed = false;
    restore = undefined;
    const content = await enqueue("panel-hook", data);
    if (content) return { messages: [...event.messages, {
      role: "custom", customType: "oms-peer", content, display: false, timestamp: Date.now(),
    }] };
  });
  pi.on("agent_settled", async (_event, ctx) => {
    if (enabled() && attempt) await enqueue("relay", payload("Stop", ctx));
  });
}
