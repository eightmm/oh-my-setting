# 개방형 표준 호환성과 기존 코드의 대응 관계

[네이티브 협업](NATIVE-COLLABORATION.md)의 실행 기록과 권한을 기준으로 한다.
현재 MCP Tasks, ACP, A2A의 지원 범위와 검증 방법은 [프로토콜 경계](NATIVE-PROTOCOLS.md)에 있다.
문서 전체 목록은 [문서 지도](README.md)에서 찾는다.

## 1. 목적과 판단 기준

OMS는 native-first, protocol-agnostic, 사용자 소유 runtime이다.

- **Native-first:** provider CLI가 이미 가진 login, sandbox, 세션, 도구 루프, 표준 지원을
  먼저 쓴다. OMS는 그 기능을 다시 만들지 않고 선택·경계·증거만 맡는다.
- **Protocol-agnostic:** 표준은 기존 owner(attempt ledger, Plan, Room, receipt, run
  capsule) 위의 adapter나 projection이다. 프로토콜마다 새 canonical state를 만들지 않는다.
- **사용자 소유 runtime:** 기본 경로는 로컬 stdio, loopback, SSH key다. 새 network
  listener, 중앙 서버, 새 dependency는 명명된 소비자와 별도 승인이 있을 때만 들인다.
- **지능은 모델에 있다:** OMS는 내부 tool loop를 만들지 않는다([AH-07](AGENT-HARNESS-WORK-PACKETS.md#9-ah-07--cli가-없는-모델-조건부)).

**채택 시험.** [Feature scope](FEATURE-SCOPE.md)의 "기존 workflow가 명명된 필요를
충족하지 못할 때만 subsystem을 더한다"는 원칙과 [보류 확장 증거표](FEATURE-SCOPE.md#deferred-expansion)를
표준에 적용한 질문이다. 모두 답해야 구현 PR로 올린다.

1. 명명된 소비자(사람, host, 플랫폼 adapter)가 있는가?
2. Native provider 기능이나 기존 OMS owner로 이미 충족되지 않는가?
3. 어떤 OMS 구성요소를 대체하거나 줄이는가, 아니면 계층만 더하는가?
4. 새 listener, trust boundary, dependency, 비용이 생기는가? 생긴다면 승인을 받았는가?
5. 실제 provider 없이 공식 자료나 fake peer로 검증할 수 있는가?
6. 기존 wire·저장 형식과 호환되고 한 PR revert로 되돌릴 수 있는가?

## 2. 기준선과 증거 등급

- 최초 조사는 `3ca60e143`에서 진행했다. [#958](https://github.com/eightmm/oh-my-setting/pull/958),
  [#959](https://github.com/eightmm/oh-my-setting/pull/959), [#960](https://github.com/eightmm/oh-my-setting/pull/960)의
  병합본 `a050de9cf`를 기준으로 이번 변경을 반영했다.
- 표에 남은 줄 번호와 외부 릴리스, provider별 관측은 최초 조사 당시의 기록이다.
  링크는 현재 소스 파일을 가리킨다. 조사 당시 Cx는 Codex CLI 0.177.4, CC는 Claude Code 2.1.346,
  agy는 Antigravity 1.5.30, Pi는 1.5.2였다. 새 버전까지 지원을 보장하지 않는다.
- Implemented와 Partially는 실행 경로가 있다. Planned는 설계, Unsupported는 미지원,
  Not applicable은 적용 범위 밖, Unverified는 증거 부족을 뜻한다.
  P0–P3은 당시 조사 우선순위다. 실제 채택은 §1의 조건을 따른다.
- code는 구현, protocol-contract는 wire fixture, regression-test는 회귀 시험,
  conformance-test는 명시된 외부 자료나 검증기, docs-only는 문서 근거다.
  시험의 존재와 이번 실행을 구분한다. 공식 suite와 live 시험의 제한은 §8에 있다.
- **ACP**는 Agent Client Protocol만 뜻한다. IBM Agent Communication Protocol과
  Agentic Commerce Protocol(OpenAI·Stripe)은 전체 이름으로 쓴다.

## 3. 호환성 매트릭스

### 3.1 Core protocols

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| MCP core (협상·stdio) | [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28), 2025-11-25, 2025-06-18, 2025-03-26 | Implemented. Core와 panel이 개정 목록 공유. Modern은 요청별 `_meta`, `server/discover` 사용 | regression-test [lib.rs](../crates/oms-mcp-server/src/lib.rs), [native.rs](../crates/oms-mcp-server/tests/native.rs) | 개정별 live 미확인 | 유지 |
| MCP resources·list_changed | 같은 개정 | Partially. `ui://` 목록·읽기와 빈 templates. Modern은 `subscriptions/listen` 미제공, listChanged 미광고. Handoff 뒤 알림은 initialize를 거친 세션에만 전달 | regression-test [native.rs](../crates/oms-mcp-server/tests/native.rs) | 미확인 | 구버전 initialize 유지 |
| MCP 부가 기능 | prompts·logging·completion·progress·pagination·sampling·roots·elicitation; 2026-07-28에서 Roots·Sampling·Logging deprecated | Unsupported(client capability 모양만 검사). Cancel은 Partially(큐의 실행 생략, 결과 대기 중단, 응답 억제) | code [`protocol.rs:24-54`](../crates/oms-mcp-server/src/protocol.rs), regression-test [`request_cancellation`](../crates/oms-mcp-server/tests/native.rs) | 미확인 | P3 |
| MCP Tasks | [확장 2026-07-28](https://modelcontextprotocol.io/extensions/tasks/overview) | Partially. Core·Full의 `oms_peer_start`에서 ask·consult·advise 및 세션에 묶인 비동기 auto. get·update·cancel | protocol-contract [peer.rs](../crates/oms-mcp-server/src/peer.rs), regression-test [native_entry_contract.rs](../crates/oms/tests/native_entry_contract.rs) | host별 세션 교체 미확인 | 양쪽 opt-in 유지 |
| MCP Apps | [ext-apps](https://modelcontextprotocol.io/extensions/apps/overview) | Partially. `ui://oms/conversation-panel/v52.html`, home v2, project-graph v2. 이전 URI, vendor metadata와 bridge 유지. UI extension 협상 미제공 | regression-test [panel.rs](../crates/oms-mcp-server/src/panel.rs), [offline_graph.cjs](../crates/oms-command-graph/tests/offline_graph.cjs) | live host 미확인 | 과거 URI 읽기 유지 |
| MCP Streamable HTTP·authorization | 2026-07-28 core, OAuth 2.1 draft-13 pin ([transport](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)) | Unsupported·Not applicable: stdio 전용, 원격은 `ssh -T` | code [`mcp_config.json`](../plugins/oms-app/mcp_config.json) | — | P3 listener·OAuth 경계 |
| A2A | [v1.0.1](https://a2a-protocol.org/latest/specification/) | Partial. 로컬 JSON-RPC 텍스트 SendMessage, GetTask, CancelTask 지원. Agent Card는 시험 전용 | protocol-contract [공식 HelloWorld와 fixture](NATIVE-PROTOCOLS.md) | 미확인 | 외부 대상과 승인 전까지 보류 |
| ACP | [초기화 v1](https://agentclientprotocol.com/protocol/v1/initialization) | Partially. `oms doctor --acp-probe` 초기화와 `OMS_PROVIDER_ACP=agy` 읽기 전용 실행 | regression-test [acp.rs](../crates/oms-command-peer/src/acp.rs), [실행 제약](NATIVE-PROTOCOLS.md) | agy 1.5.31 초기화 확인, Gemini CLI는 문서 | 쓰기·재개·모델 지정 미지원 |
| Open Responses | spec 2026-04-24 "Current", 성숙도 표기 없음, LF Projects ([site](https://www.openresponses.org/)) | Partially: 실험 loopback gateway가 `/v1/responses` 전달·`/v1/messages` 번역. Stateless, chunked 거절, upstream 오류를 자체 error로 교체 | code [`gateway.rs:254-273, 364-440`](../crates/oms-command-providers-skills/src/gateway.rs), [`messages.rs`](../crates/oms-command-providers-skills/src/messages.rs); 시험 없음 | Pi가 `openai-responses`로 gateway 소비; provider 지원은 로고뿐 | P1 fake Backend 시험 |
| AG-UI | 1.0 stable·frozen, 2026-09-30 공지; MIT, CopilotKit ([docs](https://docs.ag-ui.com/)) | Unsupported(원천 데이터만, §4.4) | — | agy 1st-party adopter; Claude Agent SDK community; Cx·CC·Pi 미기재 | P2 canonical projection 뒤 |
| A2UI | v1.0 stable, 2026-11-11 ([site](https://a2ui.org/)) | Unsupported. A2UI renderer 없음 | — | MCP Apps 경유만 | P3 |
| IBM Agent Communication Protocol | A2A로 병합(2025-08, 3rd-party 근거) | Not applicable | — | — | P3 |
| Agent Protocol | 2024년부터 비활성(독립 guide) ([site](https://agentprotocol.ai/)) | Unsupported(agent-supervisor CLI가 유사) | — | — | P3 |

### 3.2 Discovery and networking

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| MCP Registry (server.json) | v1.8.30 Latest(연도 추론), "Preview" 문구는 낡음 ([repo](https://github.com/modelcontextprotocol/registry)) | Unsupported | — | — | P3 게시는 별도 승인 |
| A2A Agent Card | 1.0 `/.well-known/agent-card.json` | Unsupported. 고정 주소와 버전 검증은 시험 전용 | protocol-contract [a2a.rs](../crates/oms-command-peer/tests/a2a.rs) | — | 공개 listener 없음 |
| ACP Registry | curated, 인증 지원 agent만 ([registry](https://agentclientprotocol.com/get-started/registry)) | Unsupported(adapter dir 탐색만) | code [`providers.rs:195-238`](../crates/oms-command-peer/src/providers.rs) | 미확인 | P3 [AH-04](AGENT-HARNESS-WORK-PACKETS.md#6-ah-04--acp-v1-client-하나-조건부-rf-02-활성화) 대상 선정 참고 |
| AGNTCY (OASF 1.1.0, SLIM v3.5.2) | LF Projects, release 연도 미표기 ([docs](https://docs.agntcy.org/)) | Unsupported | — | 미확인 | P3 |
| ANP 1.2 | 커뮤니티, Apache-2.0 ([repo](https://github.com/agent-network-protocol/AgentNetworkProtocol)) | Unsupported | — | 미확인 | P3 |

### 3.3 Instructions, skills and schema

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| AGENTS.md | 버전 표기 없음, AAIF 관리 ([agents.md](https://agents.md/)) | Partially: [`global-AGENTS.md`](../rules/global-AGENTS.md) 하나를 세 provider 경로에 symlink. Project loader block은 install-local 경로를 가리키고 CLAUDE.md·GEMINI.md에 복사. Pi에는 OMS 규칙 미배포 | code [`install.rs:174-187`](../crates/oms-command-lifecycle/src/install.rs), [`project.rs:580-587`](../crates/oms-command-providers-skills/src/project.rs) | Cx 지원; CC는 CLAUDE.md가 없을 때만; agy·Pi 미확인 | P2 loader에 규칙 inline |
| Agent Skills | 버전 표기 없음, Anthropic 기원 ([spec](https://agentskills.io/specification)) | Implemented(엄격 subset). `oms-` prefix와 orphan-reference 규칙이 외부 skill import를 막음; 검사는 lint·test 시점만 | regression-test [`skills.rs:10-32, 178-243`](../crates/oms-command-providers-skills/src/skills.rs) | Cx·agy `.agents/skills`; CC 미확인; Pi 미배포 | P3 |
| Agent Plugins | 1.0.0, 날짜 미표기 ([site](https://agent-plugins.org/)) | Partially: `plugins/oms`·`oms-ssh`만 1.0.0 `$schema`; 나머지는 provider 형식 | conformance-test(vendored schema, SHA-256 pin; provenance 미기록, 미지원 keyword 무시) [`project_parity.rs:1384-1491`](../crates/oms-command-providers-skills/tests/project_parity.rs) | TSC에 Anthropic·Google 미기재 | P2 provenance 기록 |
| Skills over MCP | ext-skills beta, SEP-2640 Final ([overview](https://modelcontextprotocol.io/extensions/skills/overview)) | Unsupported | — | ChatGPT Partial, 나머지 미확인 | P3 |
| llms.txt | v2.1 proposal ([site](https://llmstxt.org/)) | Not applicable(공개 웹사이트 없음) | — | — | P3 |
| JSON Schema | 2020-12 ([spec](https://json-schema.org/specification)) | Partially: test 전용 subset interpreter. Tool schema에 dialect 없고 인자는 수작업 검사; outputSchema는 도구 1개 | protocol-contract [`project_parity.rs:1256-1372`](../crates/oms-command-providers-skills/tests/project_parity.rs), [`tools.json:504`](../crates/oms-mcp-server/src/tools.json) | — | P2 미지원 keyword fail-closed |
| JSON-LD 1.1, Schema.org 30.1, RDF 1.2·OWL 2 | W3C REC / 2026-09-16 / CRD·REC | Not applicable(RO-Crate export만 JSON-LD 사용) | — | — | P3 |

### 3.4 Tool, API and event

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| JSON-RPC 2.0 | [2.0](https://www.jsonrpc.org/specification) | Implemented. MCP server의 요청 검증과 각 client의 제한된 프레임 처리. Codex app-server에만 버전 생략 허용 | protocol-contract [protocol.rs](../crates/oms-mcp-server/src/protocol.rs), regression-test [rpc.rs](../crates/oms-context/src/rpc.rs) | Cx app-server | transport별 인증·기한 유지 |
| OpenAPI | 3.2.1, 2026-09-10 ([spec](https://spec.openapis.org/oas/latest.html)) | Planned(OMS-05·PIPE-08 소비자 선택 시) | docs-only [Platform API §8](PLATFORM-API-ARCHITECTURE.md#8-transport와-플랫폼-연결) | — | P3 |
| AsyncAPI 3.1.0, Arazzo 1.1.0 | 2026-01-31 / 2026-05-17 | Unsupported | — | — | P3 |
| UTCP 1.1, WebMCP | 거버넌스 불명 / W3C CG draft 2026-12-10 | Unsupported / Not applicable(browser surface 없음) | — | — | P3 |
| SSE | WHATWG Living Standard | Partially(gateway만) | code [`gateway.rs:164-177, 330-336`](../crates/oms-command-providers-skills/src/gateway.rs) | — | P3 재사용 후보 |
| WebSocket | RFC 6455 | Partially: Codex notify client(Unix socket), 시험 없음 | code [`notify.rs:111-246`](../crates/oms-command-hooks/src/notify.rs) | Cx app-server control socket | P3 |
| gRPC, Protobuf Edition 2024 | — | Unsupported | — | — | P3 |
| CloudEvents 1.0.2 | CNCF Graduated ([site](https://cloudevents.io/)) | Unsupported(journal envelope가 유사) | code [`schema.rs:559-568`](../crates/oms-command-journal/src/schema.rs) | — | P3 |

### 3.5 Identity and security

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| OAuth 2.1, RFC 9700, PKCE, OIDC Core | draft-ietf-oauth-v2-1-18(MCP는 -13 pin) ([datatracker](https://datatracker.ietf.org/doc/draft-ietf-oauth-v2-1/)) / BCP 240 / RFC 7636 / 1.0 | Not applicable: OMS는 token을 발급하지 않음. Linear token은 사용자가 env로 제공, install flow 없음 | docs-only [INTAKE](INTAKE.md) | native CLI가 login·refresh 소유 | P3 |
| RFC 6750 bearer 사용 | 2012 | Partially: gateway가 자식에 프로세스별 capability 전달, 상수 시간 비교, Host 고정, Origin 거부. 403 경로 시험 없음 | code [`gateway.rs:52-60, 236-249`](../crates/oms-command-providers-skills/src/gateway.rs) | Cx bearer는 app-server legacy 경로에서 export | P1 gateway 인증 시험 |
| JWT, JWS·JWK | RFC 7519 / 7515·7517 | Partially(Codex bearer의 exp만 읽음, 서명 검증 없음; scrubber jwt-like 분류) / Unsupported(receipt 서명 없음) | code [`broker.rs:155-185`](../crates/oms-command-providers-skills/src/broker.rs) | — | P3 |
| TLS client | RFC 8446 | Partially. Gateway와 intake는 HTTPS에서 curl `--tlsv1.2` 하한을 사용한다. Intake의 loopback HTTP는 프록시를 우회한다. | code [https.rs](../crates/oms-command-providers-skills/src/https.rs), [transport.rs](../crates/oms-command-intake/src/transport.rs) | — | 경로와 환경 정책 구분 |
| HMAC | RFC 2104·4231 | Implemented: Linear 서명 상수 시간 비교, 60초 창 | conformance-test(RFC 4231 case 1·2·6, primitive만) [`crypto.rs:122-215`](../crates/oms-command-intake/src/crypto.rs) | — | 유지 |
| RFC 8705, 8693, 9449, 9728 | Standards Track | Not applicable: 로컬 대응물은 SSH key, gateway capability 하향, stdin nonce·SO_PEERCRED | code [`services_dispatch.rs:18-38`](../crates/oms/src/services_dispatch.rs) | — | P3 |
| RFC 9396 RAR | 2023 | Not applicable: consult grant {targets, max_calls}, role, `--scope`가 유사 | code [`auto_consult.rs:42-51`](../crates/oms-command-peer/src/auto_consult.rs) | — | 로컬 grant 유지 |
| SPIFFE, DID, VC 2.0, SCIM 2.0 | CNCF Graduated / W3C REC·CR / REC / RFC 7643·7644 | Not applicable(agent identity는 env 주장) | — | — | P3 |
| WIMSE AIMS, agent-grants, AuthZEN COAZ | IETF WG draft / individual draft / OIDF WG draft | Not applicable(감시만) | — | — | P3 |
| 로컬 자격 격리·위임·공유 | 표준 없음 | Partially. 공통 환경변수 분류와 실행 경로별 차단·제거·허용을 구분 | regression-test [provider_env.rs](../crates/oms-scrub/src/provider_env.rs), code [account_binding.rs](../crates/oms-command-panel/src/account_binding.rs) | 인증은 native CLI 소유 | 계정 간 격리 유지 |

### 3.6 Observability

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| W3C Trace Context L1 | [REC](https://www.w3.org/TR/trace-context/) | Partially. `traceparent` 검증, 로컬 attempt의 trace·span 발급과 peer 자식 환경 전파. tracestate·baggage 미저장 | regression-test [trace.rs](../crates/oms-context/src/trace.rs), [tests.rs](../crates/oms-command-operations/src/tests.rs) | 외부 CLI 전파 미확인 | §4.5 |
| Trace Context L2 | CRD 2024-03-28 | Not applicable(감시) | — | — | P3 |
| OpenTelemetry 1.63.0, OTLP 1.12.0 | OTLP trace·metric·log Stable ([OTLP](https://opentelemetry.io/docs/specs/otlp/)) | Unsupported: `otel-export`는 2d84f9a28에서 제거(30일 호출자 없음), OTel crate 없음 | docs-only [CHANGELOG](../CHANGELOG.md) | 미확인 | P3 소비자 전 부활 금지 |
| OTel GenAI semconv | [GenAI spans](https://github.com/open-telemetry/semantic-conventions-genai/blob/main/docs/gen-ai/gen-ai-spans.md) | Unsupported. §4.5에서 필드 의미만 비교 | code [metrics.rs](../crates/oms-command-telemetry/src/metrics.rs), [usage.rs](../crates/oms-command-telemetry/src/store/usage.rs) | 미확인 | exporter 보류 |
| OTel GenAI MCP 규약 | Development | Unsupported | — | — | P3 |
| OpenInference, OpenMetrics 1.0, OpenEnv | 버전 미상 / Prometheus text 0.0.4·OM 1.0 / early development | Unsupported | — | — | P3 |

### 3.7 Runtime, sandbox and HPC

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| OCI Image·Distribution·Runtime | [OCI](https://opencontainers.org/) | Unsupported. Apptainer는 로컬 SIF만 사용한다. `isolated`와 `remote`는 선언 전용이며 SSH 실행은 별도 경로다. | code [backend.rs](../crates/oms-runtime/src/backend.rs), [services_apptainer.rs](../crates/oms/src/services_apptainer.rs) | — | 실행 가능으로 표시하지 않음 |
| OpenSandbox | 1.3.1, 2026-12-14 ([repo](https://github.com/alibaba/OpenSandbox)) | Unsupported: opt-in bwrap·sandbox-exec wrapper(기본 꺼짐, network 허용 고정) | regression-test [`sandbox.rs:148, 233`](../crates/oms-supervisor/src/sandbox.rs) | Cx·agy `--sandbox`, CC plan mode | P3 AH-06 대비 평가 |
| Kubernetes agent-sandbox | v1.0.14, 2026-12-10 | Unsupported | — | — | P3 |
| GA4GH TES | v1.1 Approved 2022-11-15 ([product](https://www.ga4gh.org/product/task-execution-service-tes/)) | Unsupported: supervisor job, ssh-adapter, slurm-submit가 개념 유사 | regression-test [`command.rs:686-724`](../crates/oms-supervisor/src/command.rs), [`ssh_adapter.rs:36`](../crates/oms-runtime/src/ssh_adapter.rs) | — | P3 |
| GA4GH WES·DRS·TRS, CWL, DRMAA | v1.1.0 / v1.5 / v2.0.2; CWL v1.2.0(repo v1.2.1, 상충); DRMAA 2.2 GFD-R-P.231 | Unsupported(TRS는 Not applicable). Sweep plan은 sbatch-array·hydra text만 출력 | code [`experiment.rs:2243`](../crates/oms-runtime/src/experiment.rs), regression-test [`ledger.rs:135-165`](../crates/oms-command-slurm-submit/src/ledger.rs) | — | P3 |

### 3.8 Research provenance and supply chain

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| W3C PROV-O·PROV-DM | REC 2013-04-30 ([TR](https://www.w3.org/TR/prov-o/)) | Unsupported: capsule이 Activity·Entity·Agent 개념에 맞지만 digest 일부가 16·32-hex prefix | 개념 anchor [`capsule.rs:68-122, 432-468`](../crates/oms-command-state/src/capsule.rs) | — | P2 exec-snapshot digest 기록 |
| RO-Crate | [1.3](https://www.researchobject.org/ro-crate/specification) | Implemented. `oms run capsule show ID --ro-crate`가 JSON-LD를 stdout에 출력 | regression-test [capsule.rs](../crates/oms-command-state/src/capsule.rs) | — | 읽기 전용 |
| Process Run Crate | [0.6](https://w3id.org/ro/wfrun/process/0.6) | Partially. 실행 파일과 종료 코드가 필요하다. 성공 종료 시 선언된 출력의 존재·해시가 불완전하면 이 profile과 완료 상태를 보류한다. | regression-test [capsule.rs](../crates/oms-command-state/src/capsule.rs) | — | §4.6 |
| SPDX 3.0.1, CycloneDX 1.7 | ISO/IEC 5962(2.x) / ECMA-424 2nd ed. | Unsupported: payload `manifest.json`은 binary sha256과 commit만 | code [`platform.sh:256`](../scripts/lib/platform.sh) | — | P3 |
| in-toto attestation v1.2.0, SLSA v1.2 | CNCF Graduated / Approved ([SLSA](https://slsa.dev/spec/v1.2/)) | Unsupported: 서명·builder identity 없음 | code [`package-native-release.sh`](../scripts/package-native-release.sh) | — | P2 unsigned Statement |

### 3.9 Commerce watchlist

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| AP2 | v0.2.0, 상태 표기 없음, FIDO 이관 미확인 ([repo](https://github.com/google-agentic-commerce/AP2)) | Not applicable | — | — | 감시 |
| UCP | 날짜 기반, 2026-08-25 경로(현재 여부 추론) ([spec](https://ucp.dev/specification/overview/)) | Not applicable | — | — | 감시 |
| Agentic Commerce Protocol | 버전 미확인, Stripe·OpenAI ([site](https://agenticcommerce.dev)) | Not applicable | — | — | 감시 |
| x402 | Protocol Version 2 ([repo](https://github.com/coinbase/x402)) | Not applicable | — | — | 감시 |
| MPP | IETF draft-ryan-httpauth-payment, revision 미확인 ([repo](https://github.com/tempoxyz/mpp-specs)) | Not applicable | — | — | 감시 |
| L402 | BLIP-26 Active ([docs](https://docs.lightning.engineering/the-lightning-network/l402/protocol-specification)) | Not applicable | — | — | 감시 |
| Visa Trusted Agent Protocol | 버전 없음, RFC 9421 기반 ([overview](https://developer.visa.com/capabilities/trusted-agent-protocol/overview)) | Not applicable | — | — | 감시 |
| Mastercard Agent Pay | 독점 program, 2025-04-29 발표 | Not applicable | — | — | 감시 |

### 3.10 P0·P1 노트

[현재 프로토콜 검증](NATIVE-PROTOCOLS.md)과 다음 과거 관측을 구분한다.

2026-12-14의 agy 1.5.30 수동 관측에서 `agy acp --stdio`가 initialize에 `protocolVersion` 1, `loadSession` true, sessionCapabilities
(resume, close, load, list, additionalDirectories, fork), `mcpCapabilities.http` true, authMethods 3개로 응답했다(R4 probe가 재현). 기존 login으로
`session/new`가 됐고, 답은 `agent_message_chunk`로 흘렀으며, `session/prompt` 응답에 `stopReason`과 `usage` 객체가 있었다(`usage`는 v1
schema 밖). 기본 mode에서 파일 읽기는 permission을 묻지 않았다. Mode는 default, accept-edits, auto, plan이 있다.

## 4. 기존 코드와 표준 매핑

### 4.1 MCP Tasks와 `oms_peer_*`

[MCP 서버](../crates/oms-mcp-server/src/peer.rs)는 기존 operation ID 또는 `grant_id:request_id`를 사용한다.
`OMS_MCP_TASKS_EXTENSION=1`과 요청별 capability가 함께 필요하다. `tasks/get`으로 완료 결과를 읽는다.
`tasks/cancel`의 응답은 접수 확인이다. 중단 완료는 상태로 확인한다.
결과·실패·수신 확인의 [대응표](NATIVE-PROTOCOLS.md)를 따른다.

### 4.2 A2A와 attempt ledger, receipt, thread·Room, intake

[공식 예제 기반 시험](../crates/oms-command-peer/tests/a2a.rs)은 operation과 외부 task·context 조합을 확인한다.
[모의 실행기](../crates/oms-command-peer/tests/peer_contract.rs)는 grant로 예약한 ID와 오프라인 표본을 묶어 한 번 실행한다.
`oms consult --a2a`는 같은 비동기 예약과 수신 경로를 호출한다. 네트워크 실행은 없다. 외부 소비자가 생기면 기존 grant, 공유 범위와 예약 증거를 유지하며
[주소·인증·artifact 제약](NATIVE-PROTOCOLS.md)을 별도로 검증해야 한다.

### 4.3 ACP와 `providers.rs` transport, supervisor duplex reactor

[doctor](../crates/oms-command-lifecycle/src/mcp_probe.rs)와 [실행기](../crates/oms-command-peer/src/acp.rs)는
[초기화 codec](../crates/oms-context/src/rpc.rs)을 공유한다.
프로세스와 종료 처리는 [기존 supervisor 연결](../crates/oms/src/services_acp.rs)이 소유한다.
[세션 설정](https://agentclientprotocol.com/protocol/v1/session-config-options)은 agy의 `mode`를
`default`로 제한한다. 모드 변경 확인 전에는 프롬프트를 보내지 않는다.
모델 고정 grant는 실행 전에 ACP를 제외한다. ACP의 초기화 성공으로 모델이나 계정 일치를 추정하지 않는다.

`oms doctor --providers`는 [공통 이름과 실행 파일](../crates/oms-context/src/provider.rs)에
[기능별 근거](../config/provider-capabilities.json)를 연결한다. 계정 격리, 모델·effort 지정, 읽기,
범위가 지정된 쓰기, 비동기 자문, 진행 신호와 결과 알림을 별도로 표시한다.
CLI 인자에 반영할 수 없는 명시적 effort는 실행 전에 거절한다. 표는 실행 권한을 부여하지 않는다.

### 4.4 AG-UI와 panel snapshot, lifecycle ledger, lead stream

[Terminal](../crates/oms-panel-core/src/consultations.rs)과 [MCP App](../crates/oms-mcp-server/src/panel.rs)은
[읽기 전용 상태](../crates/oms-command-state/src/state_projection.rs)와 협업 기록을 사용한다.
OMS가 관측한 호출 관계만 표시한다. AG-UI event stream과 JSON Patch는 제공하지 않는다.

### 4.5 OTel GenAI와 telemetry 필드

[로컬 ledger](../crates/oms-command-operations/src/storage.rs)는 `attempt.created`에서 새 trace와 span을 발급할 수 있다.
명시된 부모 attempt가 있으면 그 로컬 기록을 먼저 찾는다. 부모 지정이 없으면
[수신 세션 주소와 목표의 해시](../crates/oms-command-peer/src/dispatch_context.rs)로 같은 프로젝트의 선행 기록을 찾는다.
범위가 지정된 새 세션은 외부 환경변수만으로 같은 trace에 합류하지 않는다.
후속 이벤트는 새 span과 부모 span으로 연결하고, [자식 프로세스](../crates/oms-command-peer/src/delegate.rs)에
검증한 `OMS_TRACEPARENT`를 전달한다. 상관관계는 실행이나 수신 권한을 부여하지 않는다.

[GenAI 규약](https://github.com/open-telemetry/semantic-conventions-genai/blob/main/docs/gen-ai/gen-ai-spans.md)의
의미를 기준으로 대응 가능한 항목을 구분한다. OMS는 OTLP 전송을 하지 않는다.

| 표준 속성 | 로컬 근거와 한계 |
|---|---|
| `gen_ai.provider.name` | OMS의 provider는 CLI를 가리킬 수 있다. 모델 서비스의 신원은 별도 확인이 필요하다. |
| `gen_ai.request.model` | 요청한 모델과 라우팅으로 선택한 모델을 구분한다. |
| `gen_ai.response.model` | [served_model](../crates/oms-command-telemetry/src/metrics.rs)에 관측 근거가 없으면 알 수 없다. |
| `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens` | [호출별 receipt](../crates/oms-command-telemetry/src/store/usage.rs)와 캐시 포함 여부를 확인한다. 누락된 사용량은 0으로 집계하지 않는다. |
| `error.type` | [실패 분류](../crates/oms-failure/src/rules.rs)를 활용할 수 있다. 프롬프트와 오류 원문은 불필요하다. |

### 4.6 PROV, RO-Crate, TES와 실행 기록

| 표준 개념 | OMS owner | 판정 |
|---|---|---|
| Process Run Crate `CreateAction`·File | [run capsule](../crates/oms-command-state/src/capsule.rs) | 기록된 Git 기준점, diff, 환경, 입력·출력과 종료 코드를 연결한다. 출력이 누락된 경우에도 일부 근거를 기본 RO-Crate로 읽을 수 있다. |
| PROV wasGeneratedBy 조회 | `run capsule whence` [`capsule.rs:656-700`](../crates/oms-command-state/src/capsule.rs) | 개념 일치 |
| PROV Activity used | run ledger·input_identity [`ledger.rs:584-605`](../crates/oms-command-runs/src/ledger.rs) | digest의 digest |
| SoftwareSourceCode·in-toto material | exec-snapshot [`exec_snapshot.rs:210-224`](../crates/oms-runtime/src/exec_snapshot.rs) | 내용 주소 기반, 재사용 가능 |
| 저장소 간 provenance join | run spine [`spine.rs:1-18, 80-97`](../crates/oms-command-state/src/spine.rs) | 읽기 projection의 기반 |
| TES Task·state | supervisor job [`command.rs:686-724`](../crates/oms-supervisor/src/command.rs), runtime_state [`storage.rs:395-409`](../crates/oms-supervisor/src/storage.rs) | executor 1개, input·output 목록 없음 |
| TES 원격 backend | ssh-adapter probe·sync-bundle·exec·reconcile·cancel·collect [`ssh_adapter.rs:36, 531-600, 2899-2962`](../crates/oms-runtime/src/ssh_adapter.rs) | 개념만, HTTP API 아님 |
| DRMAA submit·status | slurm-submit intent → submitted → reconciled [`reconcile.rs:124`](../crates/oms-command-slurm-submit/src/reconcile.rs) | 약함, Slurm만 |

## 5. 중복과 제거 후보

| 경로 | 현재 처리 |
|---|---|
| Provider 환경변수 | [공통 분류](../crates/oms-scrub/src/provider_env.rs)를 쓴다. 실행별 인증 방식은 유지한다. |
| JSON-RPC, ACP 초기화, broker 모델 목록 | [공통 codec과 목록 순회](NATIVE-PROTOCOLS.md)로 통합했다. 단일 범용 transport는 추가하지 않았다. |
| Panel URI | [동일한 버전 검사](../crates/oms-mcp-server/src/panel.rs)로 conversation-panel v1–51, home v1–2를 읽는다. 0, 앞자리 0, 미발행 버전은 거부한다. |
| Skill metadata | [manifest](../skills.manifest.json)의 triggers는 명시적 힌트 경로가 사용한다. 기본 탐색은 native host에 맡긴다. |
| 표준별 저장소 | Tasks는 기존 실행 영수증, RO-Crate는 run capsule, trace는 attempt 기록을 사용한다. |

## 6. 로드맵

**과거 계획** · R1–R6과 N1–N4는 [#959](https://github.com/eightmm/oh-my-setting/pull/959)와
[#960](https://github.com/eightmm/oh-my-setting/pull/960) 당시의 작업 구분이다.
당시의 [전체 계획](https://github.com/eightmm/oh-my-setting/blob/a050de9cf7afdd7ba202f8a545ff22fe0bd07ac7/docs/OPEN-STANDARDS.md)은
역사 자료로 남긴다. 현재 지원 여부는 §3과 [프로토콜 경계](NATIVE-PROTOCOLS.md)에서 확인한다.
새 공개 listener, A2A 서버, OTLP exporter와 과학 워크플로 실행기는 명명된 소비자가 생기기 전까지 보류한다.

## 7. Native-first 전환과의 통합

[grant 상태](../crates/oms-command-peer/src/auto_consult/background.rs)는 `oms consult --auto-status`와
화면에서 읽는다. `reasons`에는 여러 원인이 함께 나타날 수 있다.

- `grant_not_configured`, `grant_revoked`, `grant_expired`는 권한 상태를 나타낸다.
- `budget_exhausted`, `budget_reserved_for_returns`, `concurrency_limit_reached`는 한도와 예약 상태를 구분한다.
- `result_pending`, `result_ready_unread`, `outcome_unknown`은 호출 이후 확인할 근거다.
- `awareness_disabled`, `unsupported_host_event`, `cooldown_active`, `no_opportunity_observed`는 관측·알림 상태다.
  기회가 관측되지 않았다는 사실로 모델의 의도를 추정할 수 없다.

상태 조회는 기존 [checkout grant](NATIVE-COLLABORATION.md)의 한도를 늘리거나 새 호출을 예약하지 않는다.
세션을 확인할 수 없는 요청은 MCP Task ID만으로 결과를 받을 수 없다.

## 8. 미검증 항목과 남은 불확실성

- 공식 MCP 서버 전체 시나리오에서 미지원 기능 등 25건이 실패했다. [검사 결과와 A2A TCK 부분 검증](NATIVE-PROTOCOLS.md)을 참고한다.
  Tasks 공식 JSON Schema도 부분 검증했다. 전체 Tasks·A2A 적합성 시험과 Open Responses compliance는 **NOT_RUN**이다.
- 실제 host에서의 MCP Apps 렌더링, 기존 프로세스를 유지한 채 호스트 세션만 바꾸는 경우의 귀속,
  ACP의 실계정 모델 고정·사용량·세션 재개는 미확인이다.
- 감독되지 않는 기존 프로세스는 `tasks/cancel`을 접수해도 계속 실행될 수 있다. `tasks/get`에서 종료를 확인한다.
- Git 기준 커밋은 버전이 있는 `CreativeWork`로 표현한다. [실행 프로그램 정보](RUN-INPUT-IDENTITY.md)를
  기록한 로컬 Bash 캡슐의 실제 출력으로 rocrate-validator 0.14.0의 오프라인 필수 검사
  (RO-Crate 1.3 63개, Process Run Crate 0.6 67개)를 통과했다. URL과 버전이 없는 실행은
  검증기의 소프트웨어 메타데이터 요건을 충족하지 못할 수 있다. 원격 파일 가용성은 검사하지 않았다.
- 외부 릴리스 시점, native provider의 기능과 사용료는 바뀔 수 있다.
  실제 계정 인증, 장시간 자율 협업 효과와 지연은 이 표나 모의 시험으로 확정할 수 없다.
