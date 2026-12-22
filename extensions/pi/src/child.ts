// Loaded only in a single-run Pi RPC host, never in the user's session.
// The core supplies an isolated profile with one permitted local model.
import { randomUUID } from "node:crypto";
import { createRequire } from "node:module";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

async function input(model: string): Promise<string> {
	const chunks: Buffer[] = [];
	let size = 0;
	for await (const bytes of process.stdin) {
		size += bytes.length;
		if (size > 2 * 1024 * 1024) throw new Error("child request too large");
		chunks.push(bytes);
	}
	// Not a valid RPC command if this extension fails to load.
	const { task, model: expected } = JSON.parse(Buffer.concat(chunks).toString("utf8"));
	if (expected !== model) throw new Error("Pi selected a different host model");
	if (typeof task !== "string" || !task.trim()) throw new Error("missing child task");
	return task;
}

export default function child(pi: ExtensionAPI) {
	const npm = process.env.OMS_CHILD_NPM;
	const ownerRunId = process.env.OMS_RUN;
	if (!npm || !ownerRunId) return;
	const resolve = createRequire(join(npm, "package.json")).resolve;
	pi.on("session_start", async (_, ctx) => {
		let release: (() => void) | undefined;
		try {
			if (!ctx.model) throw new Error("no child model");
			const model = `${ctx.model.provider}/${ctx.model.id}`;
			const task = await input(model);
			const d = await import(resolve("pi-subagents/delegation"));
			const { resolveSubagentLaunchContract } = await import(resolve("pi-subagents/preflight"));
			const caps = await import(resolve("pi-subagents/capability-ceiling"));
			const sessionId = ctx.sessionManager.getSessionId();
			const agent = "delegate";
			const handle = caps.registerSubagentCapabilityCeiling({ sessionId, source: "oms",
				ceiling: { allowedAgents: [agent], allowedTools: [], denyExtensions: true } });
			release = () => handle.dispose();
			const key = { requestId: randomUUID(), ownerRunId, nodeId: "leaf" };
			const request = { ...key, task, agent, model, context: "fresh", cwd: ctx.cwd, thinking: "off",
				skill: false, artifacts: false, intercomBridge: { mode: "off" }, toolBudget: { hard: 0, block: "*" }, result: { kind: "text" } };
			const pre = await resolveSubagentLaunchContract({ ...request, parentSessionId: sessionId, projectTrusted: false,
				capabilityCeiling: caps.resolveSubagentCapabilityCeiling(sessionId), runtimeSnapshotHost: pi,
				availableModels: ctx.modelRegistry.getAvailable(), knownProviders: () => ctx.modelRegistry.getAll().map(m => m.provider) });
			if (!pre.ok) throw new Error(pre.message);
			const { tools, launchContractDigest, model: effective } = pre.contract;
			if (effective !== `${model}:off` || pre.contract.agent.source !== "builtin" || !launchContractDigest ||
				!tools.disableAmbientExtensions || tools.effectiveAllowlist.length || tools.effectiveMcpTools.length || tools.fanoutAuthorized)
				throw new Error("unexpected child launch contract");
			await new Promise<void>((done, fail) => {
				const off = pi.events.on(d.SUBAGENT_DELEGATION_RESPONSE_EVENT, (value) => {
					const reply = value as { requestId: string; ownerRunId: string; nodeId: string; launchContractDigest?: string;
						status: string; error?: string; model?: string; result?: { kind: string; text: string } };
					if (reply?.requestId !== key.requestId || reply.ownerRunId !== ownerRunId || reply.nodeId !== key.nodeId) return;
					off();
					if (reply.status !== "completed") return fail(new Error(reply.error || reply.status));
					if (reply.model !== effective || reply.launchContractDigest !== launchContractDigest || reply.result?.kind !== "text")
						return fail(new Error("child response does not match preflight"));
					pi.appendEntry("oms_child", { reply });
					done();
				});
				pi.events.emit(d.SUBAGENT_DELEGATION_REQUEST_EVENT, request);
			});
		} catch (e) {
			pi.appendEntry("oms_child", { error: String(e).slice(0, 2048) });
		} finally {
			release?.();
			ctx.shutdown();
		}
	});
}
