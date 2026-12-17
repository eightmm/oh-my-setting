import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { PANE, Pane } from "../src/pane.ts";
import { binary, until } from "./rig.ts";

const hasTmux = spawnSync("tmux", ["-V"]).status === 0;

/** A tmux server of this test only, and an environment as if Pi ran in it. */
async function inside(work: (tmux: (...args: string[]) => string, pane: string, dir: string) => Promise<void>): Promise<void> {
	const dir = realpathSync(mkdtempSync(join(tmpdir(), "oms-v2-pane-")));
	const saved = { ...process.env };
	const run = (...args: string[]) => execFileSync("tmux", ["-L", "t", ...args], { env: { ...saved, TMUX_TMPDIR: dir, TMUX: "" }, encoding: "utf8" }).trim();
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
		await pane.open();
		await until("the second pane", () => panes(tmux).length === 2);
		const side = panes(tmux).find((id) => id !== main) as string;
		await until("a frame", () => tmux("capture-pane", "-p", "-t", side).includes("hello from pi"));
		assert.match(tmux("capture-pane", "-p", "-t", side), /한글 🚀/);
		assert.deepEqual(asked[0], [PANE, 50], "it draws for the size the pane reports");
		assert.equal(tmux("display", "-p", "-t", side, "#{pane_width}"), String(PANE));
		assert.equal(tmux("display", "-p", "-t", side, "#{pane_input_off}"), "1", "keys typed there go nowhere");
		assert.equal(programs(dir).length, 1);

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

test("closing the pane from Pi's side removes it and tells nobody", { skip: !hasTmux && "no tmux here" }, async () => {
	await inside(async (tmux, main, dir) => {
		const ended: boolean[] = [];
		const pane = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		await pane.open();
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
		await assert.rejects(pane.open());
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
		const opening = early.open();
		early.close();
		await opening;
		assert.deepEqual([panes(tmux), ended], [[main], []]);
		writeFileSync(join(dir, "file"), "");
		process.env.XDG_RUNTIME_DIR = join(dir, "file");
		const pane = new Pane(() => ["x"], (byUser) => ended.push(byUser));
		await assert.rejects(pane.open());
		pane.close(false);
		assert.deepEqual([pane.gone, ended], [true, [false]]);
	});
});
