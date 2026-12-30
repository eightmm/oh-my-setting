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
		name: "multi-file-edit",
		files: { "src/port.ts": "export const DEFAULT_PORT = 8080;\n", "README.md": "Default port: 8080\n" },
		prompt: "기본 포트를 `8080`에서 `9090`으로 바꾸도록 `src/port.ts`와 `README.md`를 수정해줘. 완료 후 `DONE`만 답해줘.",
		expected: "DONE",
		change: { "src/port.ts": "export const DEFAULT_PORT = 9090;\n", "README.md": "Default port: 9090\n" },
	},
];
