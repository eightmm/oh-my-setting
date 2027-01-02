// Opt-in: Pi has one footer slot, and another extension may own it.
import { basename } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { truncateToWidth, visibleWidth } from "@earendil-works/pi-tui";
import { flat, middle } from "./format.ts";
import { level } from "./view.ts";

let compact: Intl.NumberFormat | undefined;
const count = (n: number) => (compact ??= new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 })).format(n);
/** A missing or impossible count is unknown, not zero: NaN gives no share, and `|| 0` keeps it out of a sum. */
const known = (n: number | undefined) => (typeof n === "number" && n >= 0 && n < Infinity ? n : Number.NaN);

// Like Pi's footer, count the entire session (including pre-compaction usage),
// but compute CH only for the most recent assistant response. Never add OMS's
// separate worker ledger to Pi's entries.
function totals(ctx: ExtensionContext) {
	let input = 0, output = 0, read = 0, write = 0, cost = 0, hit: number | undefined;
	let partial = false;
	for (const entry of ctx.sessionManager.getEntries()) {
		const response = entry.type === "message" && entry.message.role === "assistant";
		// An earlier response's share must not stand for one without usage.
		if (response) hit = undefined;
		const u = entry.type === "message"
			? (entry.message.role === "assistant" || entry.message.role === "toolResult") && entry.message.usage
			: (entry.type === "usage" || entry.type === "compaction" || entry.type === "branch_summary") && entry.usage;
		if (!u) {
			if (response) partial = true;
			continue;
		}
		const incoming = known(u.input), outgoing = known(u.output);
		const cached = known(u.cacheRead), written = known(u.cacheWrite), price = known(u.cost?.total);
		const prompt = incoming + cached + written;
		if (!Number.isFinite(prompt + outgoing + price)) partial = true;
		input += incoming || 0;
		output += outgoing || 0;
		read += cached || 0;
		write += written || 0;
		cost += price || 0;
		if (response && Number.isFinite(prompt) && prompt > 0) hit = cached / prompt * 100;
	}
	return { input, output, read, write, cost, hit, partial };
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
				const incoming = `${stats.partial ? "partial " : ""}↑${count(input)}`;
				const traffic = [`${incoming}  ↓${count(output)}`];
				if ((read || write) && hit !== undefined) traffic.push(theme.fg("accent", `CH ${hit.toFixed(1)}%`));
				if (read || write) traffic.push([read && `R${count(read)}`, write && `W${count(write)}`].filter(Boolean).join("  "));
				if (cost > 0) traffic.push(dim(cost < 0.0005 ? "est <$0.001" : `est $${cost.toFixed(3)}`));
				const room = width - visibleWidth(budget) - 2;
				const fits = (gap: string) => visibleWidth(traffic.join(gap)) <= room;
				// Separators give way before a field does.
				const gap = fits(sep) ? sep : "  ";
				// Drop whole secondary fields rather than showing a partial number.
				while (traffic.length > 1 && !fits(gap)) traffic.pop();
				const shown = fits(gap) ? traffic.join(gap) : visibleWidth(incoming) <= room ? incoming : "";
				const lines = [pair(left, right), pair(shown, visibleWidth(budget) > width ? dim("CTX") : budget)];
				const statuses = [...data.getExtensionStatuses().values()].map(flat).filter(Boolean);
				if (statuses.length) lines.push(truncateToWidth(statuses.join(sep), width));
				return lines;
			},
		};
	});
}
