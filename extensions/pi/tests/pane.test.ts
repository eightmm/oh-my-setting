import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { above, area, due, inTmux, mouseBack, mouseOn, Pane, place, SHRINK_MS, tmuxColour } from "../src/pane.ts";
import { passing } from "../src/notify.ts";
import { binary, until } from "./rig.ts";

const BESIDE = { at: "beside", size: 38 } as const;
const hasTmux = spawnSync("tmux", ["-V"]).status === 0;

/** A tmux server of this test only, and an environment as if Pi ran in it. */
async function inside(work: (tmux: (...args: string[]) => string, pane: string, dir: string) => Promise<void>, server = "t"): Promise<void> {
	const dir = realpathSync(mkdtempSync(join(tmpdir(), "oms-v2-pane-")));
	const saved = { ...process.env };
	const run = (...args: string[]) => execFileSync("tmux", ["-L", server, ...args], { env: { ...saved, TMUX_TMPDIR: dir, TMUX: "" }, encoding: "utf8" }).trim();
	try {
		run("new-session", "-d", "-s", "s", "-x", "200", "-y", "50", "sleep 600");
		const [socket, pid, pane] = run("display", "-p", "-t", "s", "#{socket_path},#{pid},#{pane_id}").split(",") as [string, string, string];
		Object.assign(process.env, { TMUX_TMPDIR: dir, TMUX: `${socket},${pid},0`, TMUX_PANE: pane, XDG_RUNTIME_DIR: dir, OMS_V2_BIN: binary });
		await work(run, pane, dir);
	} finally {
		try {
			run("kill-server");
		} catch {}
		process.env = saved;
		rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
	}
}

/** `oms-v2 pane` processes started for this directory. */
const programs = (dir: string) =>
	spawnSync("ps", ["-eo", "args"]).stdout.toString().split("\n").filter((l) => l.includes(" pane ") && l.includes(dir));

const panes = (tmux: (...args: string[]) => string) => tmux("list-panes", "-t", "s", "-F", "#{pane_id}").split("\n");

test("a pane opens beside Pi, is painted, ends once when the user kills it and leaves nothing", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		const ended: boolean[] = [];
		const asked: [number, number][] = [];
		const pane = new Pane((width, height) => (asked.push([width, height]), ["hello from pi", "한글 🚀"]), (byUser) => ended.push(byUser));
		await pane.open(BESIDE);
		await until("the second pane", () => panes(tmux).length === 2);
		const side = panes(tmux).find((id) => id !== main) as string;
		await until("a frame", () => tmux("capture-pane", "-p", "-t", side).includes("hello from pi"));
		assert.match(tmux("capture-pane", "-p", "-t", side), /한글 🚀/);
		assert.deepEqual(asked[0], [38, 50], "it draws for the size the pane reports");
		assert.equal(tmux("display", "-p", "-t", side, "#{pane_width}"), "38");
		assert.equal(tmux("display", "-p", "-t", side, "#{pane_input_off}"), "1", "keys typed there go nowhere");
		assert.equal(programs(dir).length, 1);
		// The user's own tmux keeps its look, its mouse setting and its hooks.
		const hooks = tmux("show-hooks", "-t", "s");
		await pane.mark();
		await mouseOn();
		assert.equal(tmux("show-options", "-w", "-t", side), "");
		assert.equal(tmux("show-options", "-p", "-t", side), "");
		assert.equal(tmux("show-options", "-q", "-t", "s", "mouse"), "");
		assert.equal(tmux("show-hooks", "-t", "s"), hooks);

		tmux("kill-pane", "-t", side);
		await until("the end is told", () => ended.length > 0);
		pane.close();
		pane.close(true);
		await new Promise((resolve) => setTimeout(resolve, 200));
		assert.deepEqual(ended, [true], "told once, as the user's doing");
		assert.deepEqual(panes(tmux), [main]);
		await until("no pane program is left", () => programs(dir).length === 0);
		assert.equal(existsSync(join(dir, "oms-v2", `pane-${process.pid}.sock`)), false);
	});
});

test("on OMS's own tmux server the pane stands apart from Pi, and nothing else changes", { skip: !hasTmux && "no tmux here" }, async () => {
	assert.deepEqual(
		["\x1b[38;2;181;130;255m", "\x1b[48;5;237m", "\x1b[34m", "\x1b[91m", "\x1b[39m", undefined].map(tmuxColour),
		["#b582ff", "colour237", "colour4", "colour9", undefined, undefined],
	);
	await inside(async (tmux, main) => {
		const global = tmux("show-options", "-gw");
		const pane = new Pane(() => ["row"], () => {});
		pane.look = { border: "colour140", tint: "colour237" };
		await pane.open(BESIDE);
		assert.equal(tmux("show-options", "-w", "-t", pane.id), "pane-active-border-style fg=colour140\npane-border-lines heavy\npane-border-style fg=colour140");
		assert.equal(tmux("show-options", "-p", "-t", pane.id), "@oms-hud 1\nwindow-active-style bg=colour237\nwindow-style bg=colour237");
		assert.equal(tmux("show-options", "-p", "-t", main), "", "Pi's pane keeps its background");
		assert.equal(tmux("display", "-p", "-t", "s", "#{pane_id}"), main, "Pi keeps the keyboard");
		assert.equal(tmux("display", "-p", "-t", main, "#{pane_height}"), "50", "and every row");
		assert.equal(tmux("show-options", "-gw"), global, "no other window changes");
		// A click into the pane, as any selection of it, gives the keyboard back to Pi; other panes can be selected.
		const active = (target: string) => tmux("list-panes", "-t", target, "-F", "#{pane_active} #{pane_id}").split("\n").find((line) => line.startsWith("1 "))?.slice(2);
		tmux("select-pane", "-t", pane.id);
		assert.equal(active(main), main);
		const shell = tmux("split-window", "-d", "-P", "-F", "#{pane_id}", "-t", main, "sleep 600");
		tmux("select-pane", "-t", shell);
		assert.equal(active(main), shell);
		tmux("kill-pane", "-t", shell);
		// Another Pi with its pane in another window of the session keeps its own.
		const pi2 = tmux("new-window", "-d", "-P", "-F", "#{pane_id}", "-t", "s:", "sleep 600");
		const hud2 = tmux("split-window", "-d", "-P", "-F", "#{pane_id}", "-t", pi2, "sleep 600");
		tmux("set-option", "-p", "-t", hud2, "@oms-hud", "1");
		tmux("select-pane", "-t", hud2);
		assert.equal(active(pi2), pi2);
		tmux("select-pane", "-t", pane.id);
		assert.equal(active(main), main);
		// Mouse mode is the session's own until OMS turns it on, and its own again after.
		await mouseOn();
		assert.equal(tmux("show-options", "-v", "-t", "s", "mouse"), "on", "its border can be dragged");
		await mouseOn();
		await mouseBack();
		assert.equal(tmux("show-options", "-q", "-t", "s", "mouse"), "", "the session had none of its own");
		tmux("set-option", "-t", "s", "mouse", "off");
		await mouseOn();
		await mouseBack();
		assert.equal(tmux("show-options", "-v", "-t", "s", "mouse"), "off");
		assert.equal(tmux("show-options", "-q", "-t", "s", "@oms-mouse-was"), "");
		// A pane kept over /reload is marked again, without colours when the theme has none.
		pane.look = {};
		tmux("set-option", "-wu", "-t", pane.id, "pane-border-lines");
		await pane.mark();
		assert.match(tmux("show-options", "-w", "-t", pane.id), /pane-border-lines heavy/);
		// The hook goes with the last pane that needs it.
		const hook = () => tmux("show-hooks", "-t", "s", "after-select-pane");
		pane.close();
		await new Promise((resolve) => setTimeout(resolve, 500));
		assert.match(hook(), /oms-hud/, "the other window's pane still needs it");
		tmux("kill-pane", "-t", hud2);
		const last = new Pane(() => ["row"], () => {});
		await last.open(BESIDE);
		last.close();
		await until("the hook is gone", () => !hook().includes("oms-hud"));
	}, "oms-v2");
	// A server of the user's at another path is theirs, whatever its name.
	await inside(async () => {
		assert.equal(inTmux(), "ours");
		process.env.TMUX = `/elsewhere/oms-v2,${process.env.TMUX?.split(",").slice(1).join(",")}`;
		assert.equal(inTmux(), "theirs");
	}, "oms-v2");
});

test("the pane moves with the shape of the window without a new program", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		const pane = new Pane((width, height) => [`${width}x${height}`], () => {});
		await pane.open(BESIDE);
		assert.deepEqual(await area(pane.id), { at: "beside", width: 200, height: 50, size: 38 });
		const [side, before] = [panes(tmux).find((id) => id !== main) as string, programs(dir)];
		const at = () => tmux("display", "-p", "-t", side, "#{pane_width}x#{pane_height} #{pane_left},#{pane_top} #{pane_input_off}");
		await pane.moveTo("beside", { at: "above", size: 12 });
		assert.deepEqual(await area(pane.id), { at: "above", width: 200, height: 50, size: 12 });
		await until("its place above", () => tmux("capture-pane", "-p", "-t", side).startsWith("200x12"));
		assert.equal(at(), "200x12 0,0 1");
		await pane.moveTo("above", { at: "above", size: 9 });
		await until("a lower one", () => tmux("capture-pane", "-p", "-t", side).startsWith("200x9"));
		await pane.moveTo("above", { at: "beside", size: 50 });
		await until("its place beside", () => tmux("capture-pane", "-p", "-t", side).startsWith("50x50"));
		assert.equal(at(), "50x50 150,0 1");
		assert.deepEqual(programs(dir), before);
		// A zoomed pane, and one the user keeps elsewhere, are left alone.
		tmux("resize-pane", "-Z", "-t", main);
		assert.equal(await area(pane.id), undefined);
		tmux("resize-pane", "-Z", "-t", main);
		const other = tmux("split-window", "-d", "-v", "-P", "-F", "#{pane_id}", "-t", main, "sleep 600");
		assert.equal((await area(pane.id))?.width, 200, "other panes do not count");
		tmux("move-pane", "-d", "-h", "-s", side, "-t", other);
		assert.equal(await area(pane.id), undefined);
		assert.equal((await area())?.width, 200);
		assert.equal(tmux("display", "-p", "-t", "s", "#{pane_id}"), main, "Pi keeps the keyboard");
		pane.close();
	});
});

test("a wide window gets the pane beside Pi, a tall one above, a small one none", () => {
	const at = (width: number, height: number, asked?: boolean, rows?: number, fixed?: number) => {
		const to = place(width, height, asked, rows, fixed);
		return to && `${to.at} ${to.size}`;
	};
	assert.deepEqual([at(140, 40), at(204, 46), at(240, 60), at(400, 100)], ["beside 38", "beside 40", "beside 48", "beside 60"]);
	assert.deepEqual([at(140, 130), at(110, 60), at(80, 50), at(200, 200)], ["above 8", "above 8", "above 8", "above 8"]);
	// Above, it is as high as its content, from a header and three rows to 16 rows, 40% of the window
	// at most, and Pi keeps 40 lines; a height the user set holds as far as Pi keeps them.
	assert.deepEqual([at(140, 130, false, 2), at(110, 60, false, 6), at(140, 130, false, 30), at(80, 50, false, 30)], ["above 4", "above 6", "above 16", "above 9"]);
	assert.deepEqual([at(140, 130, false, 2, 20), at(80, 50, false, 2, 20), at(140, 130, false, 30, 3)], ["above 20", "above 9", "above 3"]);
	assert.deepEqual([above(30, 30), above(30, 40)], [4, 4], "never fewer than a header and three rows");
	assert.deepEqual([at(139, 49), at(79, 200), at(200, 19), at(0, 0)], [undefined, undefined, undefined, undefined]);
	assert.deepEqual([at(100, 40, true), at(99, 40, true), at(100, 90, true)], ["beside 38", undefined, "above 8"]);
	for (let width = 0; width < 420; width += 7) {
		for (let height = 0; height < 220; height += 3) {
			const to = place(width, height);
			if (to?.at === "beside") assert.ok(width - to.size - 1 >= 100, `${width}x${height}`);
			if (to?.at === "above") assert.ok(height - to.size - 1 >= 40, `${width}x${height}`);
			const tall = place(width, height, false, 99);
			if (tall?.at === "above") assert.ok(height - tall.size - 1 >= 40 && tall.size <= Math.max(4, 0.4 * height), `${width}x${height}`);
		}
	}
});

test("a pane above grows at once and shrinks only after its content has needed less for a while", () => {
	assert.deepEqual(due(6, 9, undefined, 100), { at: 100 }, "more rows at once");
	assert.deepEqual(due(6, 9, 50, 100), { at: 100 }, "also after a moment of fewer");
	assert.deepEqual(due(6, 6, 50, 100), {}, "the height it has: nothing, and the wait starts again");
	assert.deepEqual(due(9, 6, undefined, 100), { at: 100 + SHRINK_MS, smaller: 100 });
	assert.deepEqual(due(9, 4, 100, 5000), { at: 100 + SHRINK_MS, smaller: 100 }, "a smaller need since then keeps the time");
	// Content that comes and goes every few seconds moves the pane only up.
	let has = 4;
	let smaller: number | undefined;
	const heights: number[] = [];
	for (let now = 0; now < 60_000; now += 1000) {
		const step = due(has, now % 6000 < 3000 ? 9 : 4, smaller, now);
		smaller = step.smaller;
		if (step.at !== undefined && step.at <= now) has = now % 6000 < 3000 ? 9 : 4;
		heights.push(has);
	}
	assert.deepEqual([...new Set(heights)], [9]);
});

test("a pane above follows its content, but not once the user gave it a height, until /oms hud", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux) => {
		let rows = 2;
		const pane = new Pane(() => Array.from({ length: rows }, (_, at) => `row ${at}`), () => {});
		pane.need = () => rows;
		await pane.open({ at: "above", size: 4 });
		// As `Hud` places it.
		const found = await area(pane.id);
		Object.assign(pane, { window: found?.height, area: `${found?.width} ${found?.height}` });
		const side = () => tmux("display", "-p", "-t", pane.id, "#{pane_height}");
		await until("its first frame", () => tmux("capture-pane", "-p", "-t", pane.id).startsWith("row 0"));
		const grown = Date.now();
		rows = 6;
		pane.paint();
		await until("a higher one", () => side() === "6");
		assert.ok(Date.now() - grown < 1500, "at once");
		rows = 30;
		pane.paint();
		await until("as high as Pi's 40 lines leave room for", () => side() === "9");
		// A user is not as quick as to drag it before tmux has answered OMS.
		await until("tmux has answered", () => !Reflect.get(pane, "busy"));
		tmux("resize-pane", "-t", pane.id, "-y", "11");
		rows = 2;
		await until("the user's height is noted", () => pane.pinned === 11);
		pane.paint();
		await new Promise((resolve) => setTimeout(resolve, 1500));
		assert.equal(side(), "11", "the user's height stays");
		pane.fixed = 7;
		await pane.unpin();
		assert.equal(side(), "7", "a height the user set");
		pane.fixed = undefined;
		await pane.unpin();
		assert.equal(side(), "4", "its content's again");
		pane.close();
	});
});

test("a pane above shrinks once its content has needed fewer rows for a while, and a new window size is not the user's", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux) => {
		const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
		let rows = 6;
		const pane = new Pane(() => Array.from({ length: rows }, (_, at) => `row ${at}`), () => {});
		pane.need = () => rows;
		// Long enough that a slow machine's late timers cannot make the flapping below look settled.
		pane.shrink = 2500;
		await pane.open({ at: "above", size: 6 });
		const found = await area(pane.id);
		Object.assign(pane, { window: found?.height, area: `${found?.width} ${found?.height}` });
		const side = () => tmux("display", "-p", "-t", pane.id, "#{pane_height}");
		await until("its first frame", () => tmux("capture-pane", "-p", "-t", pane.id).startsWith("row 0"));
		// Content that comes and goes sooner than that leaves it as it is.
		for (const each of [2, 6, 2, 6, 2, 6, 2, 6]) {
			rows = each;
			pane.paint();
			await wait(300);
		}
		assert.equal(side(), "6");
		const since = Date.now();
		rows = 2;
		pane.paint();
		await until("lower once its content has needed less for a while", () => side() === "4");
		assert.ok(Date.now() - since >= 2400, "not before its content needed less for that long");
		// At once, also while tmux has not yet answered the shrink.
		rows = 30;
		pane.paint();
		await until("as high as Pi's 40 lines leave room for", () => side() === "9");
		await until("tmux has answered", () => !Reflect.get(pane, "busy"));
		tmux("resize-window", "-t", "s", "-y", "8");
		await until("a size the window gave it", () => side() !== "9");
		// Past the pause after which a height not OMS's would count as the user's, and its look.
		const resized = Date.now();
		await until("looked at the new size", () => Date.now() - resized > 1500 && !Reflect.get(pane, "checking"));
		assert.equal(pane.pinned, undefined, "a new window size is not the user's");
		pane.close();
	});
});

test("a pane an older version left above Pi follows its content after /reload, unless the user sized it", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main) => {
		const reload = async (size: number) => {
			const kept = new Pane(() => ["row"], () => {});
			await kept.open({ at: "above", size });
			await until("its first frame", () => tmux("capture-pane", "-p", "-t", kept.id).startsWith("row"));
			// As a version before this one left it: other code, and no note of the height it gave.
			const { moveTo, close } = Pane.prototype;
			Object.setPrototypeOf(kept, { moveTo, close, paint() {} });
			for (const field of ["placed", "window", "due", "checked", "busy"]) Reflect.deleteProperty(kept, field);
			const pane = Pane.adopt(kept);
			pane.need = () => 7;
			pane.claim((await area(pane.id)) ?? { width: 0, height: 0 });
			pane.paint();
			return pane;
		};
		const height = (pane: Pane) => tmux("display", "-p", "-t", pane.id, "#{pane_height}");
		const given = await reload(5);
		await until("the height of its content", () => height(given) === "7");
		given.close();
		await until("it is gone", () => panes(tmux).length === 1 && panes(tmux)[0] === main);
		const sized = await reload(15);
		await new Promise((resolve) => setTimeout(resolve, 2000));
		assert.equal(height(sized), "15", "a height no version of OMS gives is the user's");
		sized.close();
	});
});

test("a size that arrives in pieces counts", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (_tmux, _main, dir) => {
		const asked: string[] = [];
		const pane = new Pane((width, height) => (asked.push(`${width}x${height}`), []), () => {});
		await pane.open(BESIDE);
		await until("the program's size", () => asked.length > 0);
		const socket = connect(join(dir, "oms-v2", `pane-${process.pid}.sock`)).on("error", () => {});
		for (const piece of ["90", " ", "10", "\n", "20", "0 1", "2", "\n"]) {
			socket.write(piece);
			await new Promise((resolve) => setTimeout(resolve, 30));
		}
		socket.destroy();
		pane.close();
		assert.deepEqual(asked.slice(-2), ["90x10", "200x12"]);
	});
});

test("closing the pane from Pi's side removes it and tells nobody", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		const ended: boolean[] = [];
		const pane = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		await pane.open(BESIDE);
		await until("the second pane", () => panes(tmux).length === 2);
		await until("the program", () => programs(dir).length === 1);
		pane.close();
		await until("the pane is gone", () => panes(tmux).length === 1);
		await until("the program ended", () => programs(dir).length === 0);
		assert.deepEqual(panes(tmux), [main]);
		assert.deepEqual(ended, []);
		assert.equal(existsSync(join(dir, "oms-v2", `pane-${process.pid}.sock`)), false);
	});
});

test("a pane that cannot start says so once and leaves no socket", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		process.env.TMUX_PANE = "%9999";
		const ended: boolean[] = [];
		const pane = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		await assert.rejects(pane.open(BESIDE));
		pane.close(false);
		pane.close(false);
		assert.deepEqual(ended, [false]);
		assert.deepEqual(panes(tmux), [main]);
		assert.equal(existsSync(join(dir, "oms-v2", `pane-${process.pid}.sock`)), false);
	});
});

test("a pane without a place for its socket says so, and one closed early opens nothing", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		const ended: boolean[] = [];
		const early = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		const opening = early.open(BESIDE);
		early.close();
		await opening;
		assert.deepEqual([panes(tmux), ended], [[main], []]);
		writeFileSync(join(dir, "file"), "");
		process.env.XDG_RUNTIME_DIR = join(dir, "file");
		const pane = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		await assert.rejects(pane.open(BESIDE));
		pane.close(false);
		assert.deepEqual([pane.gone, ended], [true, [false]]);
	});
});

test("a notice is let through Pi's pane alone, only while it is written", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, pane) => {
		const other = tmux("split-window", "-d", "-P", "-F", "#{pane_id}", "-t", pane, "sleep 600");
		const seen = (target: string) => tmux("display", "-p", "-t", target, "#{allow-passthrough}");
		let during: string[] = [];
		await passing(pane, () => (during = [seen(pane), seen(other)]));
		assert.deepEqual(during, ["on", "off"]);
		assert.equal(seen(pane), "off");
		assert.equal(tmux("show-options", "-p", "-t", pane, "-v", "allow-passthrough"), "", "the pane's own setting is gone again");
		// One the user turned on stays on.
		tmux("set-option", "-p", "-t", pane, "allow-passthrough", "all");
		await passing(pane, () => {});
		assert.equal(seen(pane), "all");
	}, "oms-v2");
});
