import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { liveCases, type LiveCase } from "./live-cases.ts";

const EXPECTED_IDS = [
	"A01", "A02", "A03", "A04",
	"B01", "B02", "B03", "B04",
	"C01", "C02", "C03", "C04",
	"D01", "D02", "D03", "D04",
	"E01", "E02", "E03", "E04",
];

const MAX_PROMPT_CHARS = 400;
const MAX_FILE_BYTES = 24_000;
const MAX_CASE_BYTES = 32_000;
const MAX_TOKEN_CHARS = 120;

const HINT_RE =
	/\b(claude|codex|gemini|gpt|opus|sonnet|haiku|qwen|llama|oms_agents|oms_status|tool_search|subagent|delegate|delegation)\b|서브에이전트|위임|에이전트|도구\s*호출|툴\s*호출/i;
const SCORING_RE = /\b(expectedFiles|rubric|pass criteria|grading|eval score)\b|정답\s*:|채점\s*기준/i;
const SECRET_RE =
	/AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9]{20,}|ghp_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]+|BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY/;

function assertValidRelPath(path: string, label: string): void {
	assert.ok(path.length > 0 && path.trim() === path, `${label}: empty or padded path`);
	assert.ok(!path.startsWith("/") && !path.endsWith("/"), `${label}: path must be relative (${path})`);
	assert.ok(!path.includes("\\") && !path.split("/").includes(".."), `${label}: unsafe path (${path})`);
}

test("liveCases covers exactly A01..E04 with unique deterministic fixtures", () => {
	assert.equal(liveCases.length, 20);
	assert.deepEqual(
		liveCases.map((c: LiveCase) => c.id),
		EXPECTED_IDS,
	);
	assert.equal(new Set(liveCases.map((c) => c.prompt)).size, 20, "all prompts must be unique");
	assert.equal(
		new Set(liveCases.map((c) => JSON.stringify(c.files))).size,
		20,
		"all file fixtures must be unique",
	);
});

test("prompts are natural Korean without model, tool, delegation, or scoring hints", () => {
	for (const c of liveCases) {
		assert.ok(c.prompt.length > 0 && c.prompt.trim() === c.prompt, `${c.id}: prompt must be non-empty and trimmed`);
		assert.ok(c.prompt.length <= MAX_PROMPT_CHARS, `${c.id}: prompt exceeds ${MAX_PROMPT_CHARS} chars`);
		assert.match(c.prompt, /[\uAC00-\uD7A3]/, `${c.id}: prompt must be in Korean`);
		assert.doesNotMatch(c.prompt, HINT_RE, `${c.id}: prompt must not contain model/tool/delegation hints`);
		assert.doesNotMatch(c.prompt, SCORING_RE, `${c.id}: prompt must not contain scoring hints`);
		assert.doesNotMatch(c.prompt, SECRET_RE, `${c.id}: prompt must not contain secrets`);
	}
});

test("files and expectedFiles are bounded, clean, and safe", () => {
	const withExpected: string[] = [];
	for (const c of liveCases) {
		const entries = Object.entries(c.files);
		assert.ok(entries.length > 0, `${c.id}: must include at least one fixture file`);

		let totalBytes = 0;
		for (const [path, content] of entries) {
			assertValidRelPath(path, `${c.id}.files`);
			assert.ok(content.length > 0, `${c.id}: file ${path} must be non-empty`);
			const bytes = Buffer.byteLength(content, "utf8");
			assert.ok(bytes <= MAX_FILE_BYTES, `${c.id}: file ${path} exceeds ${MAX_FILE_BYTES} bytes`);
			totalBytes += bytes;
			assert.doesNotMatch(content, SCORING_RE, `${c.id}: file ${path} must not contain scoring markers`);
			assert.doesNotMatch(content, SECRET_RE, `${c.id}: file ${path} must not contain secrets`);
		}
		assert.ok(totalBytes <= MAX_CASE_BYTES, `${c.id}: total fixture bytes exceed ${MAX_CASE_BYTES}`);

		if (c.expectedFiles !== undefined) {
			withExpected.push(c.id);
			const expectedEntries = Object.entries(c.expectedFiles);
			assert.ok(expectedEntries.length > 0, `${c.id}: expectedFiles must not be empty when defined`);
			for (const [path, content] of expectedEntries) {
				assertValidRelPath(path, `${c.id}.expectedFiles`);
				assert.ok(content.length > 0, `${c.id}: expected file ${path} must be non-empty`);
				assert.ok(Buffer.byteLength(content, "utf8") <= MAX_FILE_BYTES, `${c.id}: expected file ${path} too large`);
				if (path in c.files) {
					assert.notEqual(content, c.files[path], `${c.id}: expectedFiles[${path}] must differ from input`);
				}
			}
		}
	}

	// Only deterministic exact edits specify expectedFiles; complex coding tasks stay manual-graded.
	assert.deepEqual(withExpected, ["A01", "A03"]);
});

test("required and forbidden substrings are well-formed and non-contradictory", () => {
	for (const c of liveCases) {
		assert.ok(c.required.length > 0, `${c.id}: required must be non-empty`);
		assert.equal(new Set(c.required).size, c.required.length, `${c.id}: duplicate required entries`);
		assert.equal(new Set(c.forbidden).size, c.forbidden.length, `${c.id}: duplicate forbidden entries`);

		for (const token of [...c.required, ...c.forbidden]) {
			assert.ok(token.length > 0 && token.trim() === token, `${c.id}: token must be non-empty and trimmed`);
			assert.ok(token.length <= MAX_TOKEN_CHARS, `${c.id}: token exceeds ${MAX_TOKEN_CHARS} chars`);
		}

		for (const req of c.required) {
			for (const forb of c.forbidden) {
				assert.notEqual(req.toLowerCase(), forb.toLowerCase(), `${c.id}: required and forbidden overlap (${req})`);
				assert.ok(!req.includes(forb), `${c.id}: forbidden "${forb}" is a substring of required "${req}"`);
			}
		}
	}
});

test("live-cases.ts is pure static data with no imports, randomness, or execution", () => {
	const src = readFileSync(new URL("./live-cases.ts", import.meta.url), "utf8");
	assert.doesNotMatch(src, /^\s*import\s/m, "live-cases.ts must have no imports");
	assert.doesNotMatch(src, /\b(require|eval|Function|fetch|execSync|spawnSync|Math\.random|Date\.now)\b/);
});
