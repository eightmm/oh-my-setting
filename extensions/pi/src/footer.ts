// Opt-in: Pi has one footer slot, and another extension may own it.
import { basename } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { truncateToWidth, visibleWidth } from "@earendil-works/pi-tui";
import { flat } from "./format.ts";
import { level, middle } from "./view.ts";

const compact = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
const count = (n: number) => compact.format(n);

// Like Pi's footer, count the entire session (including pre-compaction usage),
// but compute CH only for the most recent assistant response. Never add OMS's
// separate worker ledger to Pi's entries.
function totals(ctx: ExtensionContext) {
	let input = 0, output = 0, read = 0, write = 0, cost = 0, hit: number | undefined;
	for (const entry of ctx.sessionManager.getEntries()) {
		const u = entry.type === "message"
			? (entry.message.role === "assistant" || entry.message.role === "toolResult") && entry.message.usage
			: (entry.type === "usage" || entry.type === "compaction" || entry.type === "branch_summary") && entry.usage;
		if (!u) continue;
		input += u.input;
		output += u.output;
		read += u.cacheRead;
		write += u.cacheWrite;
		cost += u.cost.total;
		if (entry.type === "message" && entry.message.role === "assistant") {
			const prompt = u.input + u.cacheRead + u.cacheWrite;
			hit = prompt && (u.cacheRead || u.cacheWrite) ? 100 * u.cacheRead / prompt : undefined;
		}
	}
	return { input, output, read, write, cost, hit };
}

export function installFooter(ctx: ExtensionContext, pi: Pick<ExtensionAPI, "getThinkingLevel">): void {
	ctx.ui.setFooter((tui, theme, data) => {
		const session = ctx.sessionManager;
		let last: string | null | undefined;
		let stats: ReturnType<typeof totals> | undefined;
		let context: ReturnType<ExtensionContext["getContextUsage"]>;
		let lastModel: ExtensionContext["model"];
		return {
			dispose: data.onBranchChange(() => tui.requestRender()),
			invalidate() {},
			render(width) {
				if (width < 1) return [];
				const leaf = session.getLeafId();
				const model = ctx.model;
				if (!stats || last !== leaf || model !== lastModel) {
					stats = totals(ctx);
					context = ctx.getContextUsage();
					last = leaf;
					lastModel = model;
				}
				const { input, output, read, write, cost, hit } = stats;
				const dim = (s: string) => theme.fg("dim", s);
				const sep = dim("  ·  ");
				const pair = (left: string, right: string) => {
					const room = width - visibleWidth(right);
					if (room < 5) return truncateToWidth(right, width);
					const start = truncateToWidth(left, room - 2);
					return start + " ".repeat(room - visibleWidth(start)) + right;
				};
				const branch = flat(data.getGitBranch() ?? "");
				const name = flat(session.getSessionName() ?? "");
				const project = theme.bold(flat(basename(ctx.cwd) || ctx.cwd));
				const left = [project, branch && theme.fg("accent", middle(branch, 28)), name && dim(name)].filter(Boolean).join(sep);
				const id = model ? flat(`${width >= 95 ? `${model.provider}/` : ""}${model.id}`) : "no model";
				const right = theme.fg("accent", middle(id, Math.max(6, Math.floor(width * 0.52)))) +
					(model?.reasoning && width >= 55 ? dim(`  ${pi.getThinkingLevel()}`) : "");
				const percent = context?.percent;
				const window = context?.contextWindow ?? model?.contextWindow;
				const used = percent == null ? dim("CTX ?") : theme.fg(level(100 - percent), `CTX ${percent.toFixed(1)}%`);
				const budget = used + (window && width >= 55 ? dim(` / ${count(window)}`) : "");
				const incoming = `↑${count(input)}`;
				const traffic = [`${incoming}  ↓${count(output)}`];
				if (hit !== undefined) traffic.push(theme.fg("accent", `CH ${hit.toFixed(1)}%`));
				if (read || write) traffic.push([read && `R${count(read)}`, write && `W${count(write)}`].filter(Boolean).join("  "));
				if (cost > 0) traffic.push(dim(`est $${cost.toFixed(3)}`));
				// Drop whole secondary fields rather than showing a partial number.
				const gap = width < 75 ? "  " : sep;
				while (traffic.length > 1 && visibleWidth(traffic.join(gap)) + visibleWidth(budget) + 2 > width) traffic.pop();
				const room = width - visibleWidth(budget) - 2;
				const trafficLine = traffic.join(gap);
				const shown = visibleWidth(trafficLine) <= room ? trafficLine : visibleWidth(incoming) <= room ? incoming : "";
				const lines = [pair(left, right), pair(shown, visibleWidth(budget) > width ? dim("CTX") : budget)];
				const statuses = [...data.getExtensionStatuses().values()].map(flat).filter(Boolean);
				if (statuses.length) lines.push(truncateToWidth(statuses.join(sep), width));
				return lines;
			},
		};
	});
}
