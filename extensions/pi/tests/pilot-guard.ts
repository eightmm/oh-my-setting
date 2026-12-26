// Loaded in all arms. Never ask Pi to answer before this extension identifies
// itself to the RPC client. No assertions or solutions are loaded in Pi.
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { resolve } from "node:path";
import { inspect } from "../src/main.ts";
import { inside } from "../src/worker.ts";

const quote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
export default function pilot(pi: ExtensionAPI) {
	pi.registerCommand("pilot-ready", { description: "Evaluation guard loaded", handler: async () => {} });
	let requests = 0;
	let workers = 0;
	pi.on("context", (_, ctx) => {
		const account = inspect(ctx);
		if (account?.model !== process.env.OMS_PILOT_MODEL || !["verified_subscription", "local"].includes(account?.billing ?? "") || ++requests > 64)
			ctx.abort();
	});
	pi.on("cache_warming_decision", () => ({ action: "stop" }));
	pi.on("session_before_compact", () => ({ cancel: true }));
	pi.on("tool_call", (event, ctx) => {
		const { toolName } = event;
		const input: Record<string, unknown> = event.input;
		const block = { block: true, reason: "Outside the disposable evaluation project or over the trial limit." };
		if (toolName === "bash" && typeof input.command === "string") {
			// Same tool in all arms, including the background path of OMS.
			const args = ["bwrap", "--die-with-parent", "--unshare-all", "--clearenv", "--setenv", "PATH", "/usr/bin:/bin",
				"--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
				"--symlink", "usr/lib64", "/lib64", "--ro-bind", process.env.OMS_PILOT_NODE!, "/usr/bin/node",
				"--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", ctx.cwd, "/work",
				"--ro-bind", resolve(ctx.cwd, ".git"), "/work/.git", "--chdir", "/work",
				"bash", "-c", input.command];
			input.command = `exec ${args.map(quote).join(" ")}`;
			return;
		}
		if (["read", "write", "edit", "ls", "grep", "find"].includes(toolName)) {
			const path = String(input.path ?? ".");
			if (path.startsWith("~") || path.startsWith("@") || !inside(ctx.cwd, resolve(ctx.cwd, path))) return block;
			return;
		}
		if (toolName === "tool_search" || toolName === "oms_changes") return;
		if (toolName === "oms_status" && !input.revoke_paid && ["routes", "models", "work", "context", "usage"].includes(String(input.about))) return;
		if (toolName === "oms_agents" || toolName === "oms_team") {
			if (input.action === "result" || input.action === "cancel") return;
			workers += toolName === "oms_agents" ? 1 : Array.isArray(input.parts) ? input.parts.length : Array.isArray(input.accounts) ? input.accounts.length : 2;
			if (workers <= 8) return;
		}
		return block;
	});
}
