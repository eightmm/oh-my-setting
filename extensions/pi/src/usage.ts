// The usage panel above the editor: one cell for each installed provider.
import type { Theme } from "@earendil-works/pi-coding-agent";
import { type Component, truncateToWidth, visibleWidth } from "@earendil-works/pi-tui";
import { clean, until } from "./format.ts";
import type { Provider } from "./protocol.ts";

type Paint = Pick<Theme, "fg" | "bold">;
type Window = NonNullable<Provider["quota"]>["windows"][number];

const BAR = 5;
const GAP = "   ";
/** Older readings say how old they are, in seconds. */
const OLD = 1800;

/** All windows of a plan, or the fullest one of each model group. */
function shown(windows: Window[]): Window[] {
	const groups = new Map<string, Window>();
	for (const w of windows) {
		const key = w.group ?? w.id;
		const seen = groups.get(key);
		if (!seen || w.used_percent > seen.used_percent) groups.set(key, w);
	}
	return [...groups.values()];
}

function meter(w: Window, theme: Paint, now: number): string {
	// After its reset a window says nothing until the next reading.
	if (w.resets_at && w.resets_at <= now) return theme.fg("muted", `${w.id} was reset`);
	const used = Math.floor(w.used_percent);
	const full = Math.min(BAR, Math.max(used > 0 ? 1 : 0, Math.round((used / 100) * BAR)));
	const color = used >= 90 ? "error" : used >= 70 ? "warning" : "success";
	const bar = theme.fg(color, "█".repeat(full)) + theme.fg("dim", "░".repeat(BAR - full));
	return `${bar} ${theme.fg(color, `${used}%`)} ${theme.fg("muted", `${w.id}${until(w.resets_at, now)}`)}`;
}

export function cell(p: Provider, theme: Paint, now = Date.now() / 1000, used = false): string {
	const name = theme.bold(p.id) + (used ? theme.fg("accent", " in use") : "");
	if (p.auth === "required") return `${name} ${theme.fg("warning", "login required")}`;
	if (p.billing === "metered") return `${name} ${theme.fg("warning", "paid API")}`;
	if (!p.quota) return `${name} ${theme.fg("muted", p.provider === "pi" ? "reports no usage" : "usage unknown")}`;
	const age = now - p.quota.observed_at;
	const old = age > OLD ? theme.fg("muted", ` · read ${age < 5400 ? `${Math.round(age / 60)}m` : `${Math.round(age / 3600)}h`} ago`) : "";
	return `${name} ${shown(p.quota.windows).map((w) => meter(w, theme, now)).join("  ")}${old}`;
}

export class Usage implements Component {
	providers: Provider[] | undefined;
	problem: string | undefined;
	main: { text: string; ok: boolean } | undefined;
	/** Accounts the user switched to. */
	using: string[] = [];
	private readonly theme: Paint;

	constructor(theme: Paint) {
		this.theme = theme;
	}

	invalidate(): void {}

	render(width: number): string[] {
		const { theme } = this;
		// Pi's footer names the model already, so only a blocked one needs a line.
		const lines = this.main && !this.main.ok ? [truncateToWidth(theme.fg("error", this.main.text), width)] : [];
		if (!this.providers) {
			return [...lines, truncateToWidth(theme.fg("muted", clean(this.problem ?? "usage: loading…")), width)];
		}
		const first = lines.length;
		for (const p of this.providers) {
			if (!p.program) continue;
			const next = truncateToWidth(cell(p, theme, undefined, this.using.includes(p.id)), width);
			const last = lines.length > first ? lines.at(-1) : undefined;
			if (last !== undefined && visibleWidth(last) + GAP.length + visibleWidth(next) <= width) {
				lines[lines.length - 1] = last + GAP + next;
			} else lines.push(next);
		}
		return lines;
	}
}
