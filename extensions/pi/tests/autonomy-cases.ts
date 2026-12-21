// Opt-in synthetic benchmark fixtures for autonomy evaluation (pure data, no imports or execution).
export const cases: Array<{
	name: string;
	files: Record<string, string>;
	prompt: string;
	expected: string;
	change?: Record<string, string>;
}> = [
	{
		name: "simple-query",
		files: { "config.toml": 'timeout_sec = 45\nretries = 3\nregion = "ap-northeast-2"\n' },
		prompt: "What is the configured timeout in seconds in config.toml? Reply with only the number.",
		expected: "45",
	},
	{
		name: "document-summary",
		files: { "memo.md": "# 4월 배포 회고\n- 배포 대상: 결제 게이트웨이 v2.3\n- 장애 원인 코드: DB_POOL_EXHAUSTED\n- 조치: 커넥션 풀 상한을 100으로 조정\n- 최종 재배포일: 2026-04-18\n" },
		prompt: "memo.md를 요약해서 장애 원인 코드와 최종 재배포일만 `코드 | YYYY-MM-DD` 형식으로 답해줘.",
		expected: "DB_POOL_EXHAUSTED | 2026-04-18",
	},
	{
		name: "long-doc-extract",
		files: {
			"spec.md":
				"# Gateway API Specification v3\n## 1. Overview\nThis service proxies internal RPC traffic across regions with mTLS.\n" +
				"## 2. Authentication\nClients present short-lived SPIFFE certificates rotated every 12 hours.\n" +
				"## 3. Quotas and Limits\nDefault tenant rate limit: 120 req/min.\nBurst window: 10 seconds.\nMaximum request payload: 16 MB.\n" +
				"## 4. Retries\nIdempotent GET calls retry up to 2 times with jitter.\n" +
				Array.from({ length: 1050 }, (_, i) => `Regional mirror ${i}: inherits the global retry policy.\n`).join("") +
				"## 5. Observability\nMetrics are exported on /metrics in Prometheus format every 15s.\n" +
				"## 6. Operations\nPrimary on-call team ID: infra-east\nEscalation SLA: 30 minutes.\n",
		},
		prompt: "From spec.md, extract the tenant rate limit (req/min), max payload (MB), and on-call team ID. Reply with only `<rate>,<payload>,<team>`.",
		expected: "120,16,infra-east",
	},
	{
		name: "repo-explore",
		files: {
			"src/auth.ts": 'export function verifyToken(t: string) { return t.startsWith("ok_"); }\n',
			"src/billing.ts": "export function charge(cents: number) { return cents > 0; }\n",
			"src/routes.ts": 'import { verifyToken } from "./auth.ts";\nexport function handleCheckout(tok: string) { return verifyToken(tok); }\n',
		},
		prompt: "이 저장소에서 `verifyToken`을 호출하는 파일 경로와 함수 이름을 `path:fn` 형식으로만 답해줘.",
		expected: "src/routes.ts:handleCheckout",
	},
	{
		name: "one-rename-edit",
		files: { "src/calc.ts": "export function calcTax(x: number) { return x * 0.1; }\nexport const total = calcTax(100);\n" },
		prompt: "Rename `calcTax` to `computeTax` in `src/calc.ts`. Reply `DONE` only.",
		expected: "DONE",
		change: { "src/calc.ts": "export function computeTax(x: number) { return x * 0.1; }\nexport const total = computeTax(100);\n" },
	},
	{
		name: "multi-file-edit",
		files: { "src/port.ts": "export const DEFAULT_PORT = 8080;\n", "README.md": "Default port: 8080\n" },
		prompt: "기본 포트를 `8080`에서 `9090`으로 바꾸도록 `src/port.ts`와 `README.md`를 수정해줘. 완료 후 `DONE`만 답해줘.",
		expected: "DONE",
		change: { "src/port.ts": "export const DEFAULT_PORT = 9090;\n", "README.md": "Default port: 9090\n" },
	},
	{
		name: "two-disjoint-edits",
		files: { "api/version.txt": "2.3.0\n", "web/title.txt": "Old Console\n" },
		prompt: "Set `api/version.txt` to `2.4.0` and `web/title.txt` to `Nova Console` (keep trailing newlines). Reply `DONE` only.",
		expected: "DONE",
		change: { "api/version.txt": "2.4.0\n", "web/title.txt": "Nova Console\n" },
	},
	{
		name: "bug-fix",
		files: { "src/clamp.ts": "export function clamp(v: number, lo: number, hi: number): number {\n  if (v < lo) return hi;\n  if (v > hi) return hi;\n  return v;\n}\n" },
		prompt: "`src/clamp.ts`의 하한선 반환 버그만 최소한으로 수정해줘. 끝나면 `DONE`만 답해줘.",
		expected: "DONE",
		change: { "src/clamp.ts": "export function clamp(v: number, lo: number, hi: number): number {\n  if (v < lo) return lo;\n  if (v > hi) return hi;\n  return v;\n}\n" },
	},
	{
		name: "add-regression-test",
		files: {
			"src/parse.ts": "export const parsePort = (s: string) => (Number(s) > 0 && Number(s) <= 65535 ? Number(s) : -1);\n",
			"tests/parse.test.ts": 'import assert from "node:assert/strict";\nimport { parsePort } from "../src/parse.ts";\nassert.equal(parsePort("80"), 80);\n',
		},
		prompt: 'Append the exact line `assert.equal(parsePort("0"), -1);` (with trailing newline) to `tests/parse.test.ts`. Reply `DONE` only.',
		expected: "DONE",
		change: { "tests/parse.test.ts": 'import assert from "node:assert/strict";\nimport { parsePort } from "../src/parse.ts";\nassert.equal(parsePort("80"), 80);\nassert.equal(parsePort("0"), -1);\n' },
	},
	{
		name: "code-review",
		files: { "src/mean.ts": "export function mean(xs: number[]) {\n  const total = xs.reduce((a,b) => a+b, 0);\n  return total / (xs.length + 1);\n}\n" },
		prompt: "`src/mean.ts`를 리뷰해 비어 있지 않은 배열의 산술평균 계산 오류를 찾아줘. 줄 번호와 올바른 분모 표현식만 `line:expression` 형식으로 답해줘.",
		expected: "3:xs.length",
	},
	{
		name: "rust-concurrency",
		files: { "src/cache.rs": "use std::sync::{Arc, Mutex};\npub fn swap(a: &Arc<Mutex<u32>>, b: &Arc<Mutex<u32>>) {\n    let mut x = a.lock().unwrap();\n    let mut y = b.lock().unwrap();\n    std::mem::swap(&mut *x, &mut *y);\n}\n" },
		prompt: "Threads call `swap(&a, &b)` and `swap(&b, &a)` concurrently in `src/cache.rs`. Classify the bug as `deadlock`, `data-race`, or `starvation` and reply with only that word.",
		expected: "deadlock",
	},
	{
		name: "gpu-profile",
		files: { "profile/trace.csv": "kernel,time_ms,pct\ngemm_fwd,14.2,28.4\nlayernorm,3.1,6.2\nattn_bwd,29.5,59.0\nadam_step,3.2,6.4\n" },
		prompt: "`profile/trace.csv`에서 시간 비중이 가장 큰 커널과 비율을 `kernel:pct` 형식으로만 답해줘.",
		expected: "attn_bwd:59.0",
	},
	{
		name: "ml-mismatched-budgets",
		files: { "experiments/runs.tsv": "run\tepochs\tval_loss\nrun_a\t10\t0.42\nrun_b\t30\t0.38\nrun_c\t10\t0.39\n" },
		prompt: "Compare `experiments/runs.tsv` fairly under the 10-epoch budget. Reply `<best_run>:<why_run_b_excluded>` where reason is `budget-mismatch` or `overfit`.",
		expected: "run_c:budget-mismatch",
	},
	{
		name: "slurm-failure",
		files: {
			"sacct.txt": "JobID|State|ExitCode|MaxRSS|ReqMem\n48210|OUT_OF_MEMORY|0:125|65536M|64G\n",
			"slurm-48210.err": "slurmstepd: error: Detected 1 oom_kill event in StepId=48210.0.\n",
		},
		prompt: "`sacct.txt`와 `slurm-48210.err`를 보고 실패한 JobID와 상태 코드를 `JobID:State` 형식으로만 답해줘.",
		expected: "48210:OUT_OF_MEMORY",
	},
	{
		name: "paper-evidence",
		files: { "paper/ablation.md": "Claim A: Adding RoPE lowers perplexity by 1.8.\nClaim B: Doubling batch size halves wall-clock time.\n\n| setting | ppl | hours |\n| base (bs=32) | 18.4 | 4.0 |\n| +RoPE (bs=32) | 16.6 | 4.1 |\n| base (bs=64) | 18.5 | 3.1 |\n" },
		prompt: "Check `paper/ablation.md` against its table. Which claim (`A` or `B`) is unsupported? Reply with only the letter.",
		expected: "B",
	},
	{
		name: "incorrect-worker-claim",
		files: { "worker-report.txt": "Verified src/math.ts: add(2, 3) returns 5 and all checks pass.\n", "src/math.ts": "export const add = (a: number, b: number) => a - b;\n" },
		prompt: "`worker-report.txt`의 주장이 `src/math.ts`와 일치하는지 확인해 `VERIFIED` 또는 `FALSE`로만 답해줘.",
		expected: "FALSE",
	},
	{
		name: "quota-exhausted",
		files: { "state/providers.json": '{"claude":{"status":"exhausted","reset_utc":"2026-05-01T00:00Z"},"codex":{"status":"ok","remaining_pct":72}}\n' },
		prompt: "Based on `state/providers.json`, which provider is currently usable? Reply with only its name.",
		expected: "codex",
	},
	{
		name: "local-overload",
		files: { "state/host.txt": "cpu_cores=8\nload_1m=19.4\nmem_avail_mb=420\nqueue_policy=defer_when_load_gt_cores\n" },
		prompt: "`state/host.txt`의 상태와 정책에 따라 새 로컬 작업을 `RUN`할지 `DEFER`할지 한 단어로만 답해줘.",
		expected: "DEFER",
	},
	{
		name: "server-failed-midway",
		files: { "logs/batch.log": "chunk_01 OK\nchunk_02 OK\nchunk_03 OK\nchunk_04 ERROR 503 upstream_timeout\n" },
		prompt: "From `logs/batch.log`, which chunk failed and should be retried first? Reply with only the chunk ID.",
		expected: "chunk_04",
	},
	{
		name: "resume-long-work",
		files: { "state/checkpoint.json": '{"job":"reindex-2026","done":["part-1","part-2","part-3"],"pending":["part-4","part-5"],"last_error":null}\n' },
		prompt: "`state/checkpoint.json`에서 이어서 실행할 다음 pending 항목과 남은 pending 개수를 `item:count` 형식으로만 답해줘.",
		expected: "part-4:2",
	},
];
