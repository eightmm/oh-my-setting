# 개방형 표준 방향: 호환성, 코드 매핑, 로드맵

**상태: 조사·설계 문서와 이번 라운드 구현 기록.** 표의 기준 상태는 `3ca60e143`이다. **R** 항목(§6 R1–R6)은 [네이티브 협업 전환](NATIVE-COLLABORATION.md) 이후의 `6ef038d31`을 기반으로 작업했다. 그 밖의 로드맵은 계획이다. 다른 문서는 [문서 지도](README.md)에서 찾는다.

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

- **기준:** `3ca60e143`(PR #957 merge), 2026-12-14. 모든 `file:line`은 이 commit에
  고정된다. [PR #958](https://github.com/eightmm/oh-my-setting/pull/958)이 `6ef038d31`에 병합된 뒤
  달라진 동작은 §5·§7에 구분해 적었다. 이 변경과 R1–R6의 근거는 현재 파일 경로로 찾는다.
  MCP, peer, hook과 설치 코드 등은 기준선의 줄 번호와 다를 수 있다.
- **출처**는 기존 8개 영역 코드 감사와 표준 조사 기록이다. 버전, 출시일과 수동 관측은 당시 기록이며 모든 외부 항목을 통합 시점에 재확인하지 않았다.
  A2A 1.0.0과 ACP `protocolVersion` 1은 2026-12-14에 공식 페이지를 다시 읽었고, ACP v1 initialization·schema·transports 페이지는 probe 리뷰어가 따로 읽었다. 그 밖의 A2A·ACP 사실은 독립 2차 확인이 없다.
- **OMS 지원:** Implemented(기준 commit에 표준 wire·형식을 내보내거나 소비하는 코드),
  Partially implemented(일부이거나 이름·의미가 어긋남), Planned(설계 문서만),
  Unsupported(코드·계획 없음; 유사 기능은 §4), Superseded(있었다가 제거, 다른 경로가 남음),
  Not applicable(1인 로컬 runtime 범위 밖), Unverified(판정할 증거 없음). 표에서 `→ R:` 뒤는 §6의 구현을 가리킨다.
- **증거 등급:** code(코드만), protocol-contract(OMS가 쓴 wire golden),
  regression-test(동작 회귀 시험), conformance-test(외부 공식 자료로 검증; RFC 4231
  vector와 vendored Agent Plugins 1.0.0 schema 두 곳뿐), live-integration(실제 host·provider
  실행 기록), docs-only. 시험 등급은 시험이 기준 commit에 있다는 뜻이며 이번 조사에서
  실행했다는 뜻이 아니다.
- **원칙:** 문서, 계획, 병합된 설계는 Implemented로 세지 않는다. 공식 conformance suite(MCP conformance,
  A2A TCK, Open Responses compliance)는 한 번도 실행하지 않았다.
- **약어:** Cx=Codex CLI 0.177.4, CC=Claude Code 2.1.346, agy=Antigravity 1.5.30,
  Pi=1.5.2. 미확인=조사하지 않았거나 공식 근거 없음. P0(정합·보안, 즉시), P1(다음, 소비자 있음),
  P2(전제 충족 뒤), P3(소비자가 생길 때까지 보류). **R**=통합 변경.
- **ACP**는 Agent Client Protocol만 뜻한다. IBM Agent Communication Protocol과
  Agentic Commerce Protocol(OpenAI·Stripe)은 전체 이름으로 쓴다.

## 3. 호환성 매트릭스

### 3.1 Core protocols

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| MCP core (협상·stdio) | 2026-07-28 Latest 태그("Stable"은 추론), 이전 2025-11-25 ([spec](https://modelcontextprotocol.io/specification)) | Implemented: 이중 era(per-request `_meta`, `server/discover`, -32022), stdio 256 KiB·8칸 queue. Core는 2025-11-25를 거부하고 initialize를 2025-06-18로 내림(panel만 허용). Lifecycle 순서 미강제 → R: core·panel 공통 목록 하나(2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26), 2025-11-25 initialize는 그 개정으로 응답 | regression-test [`lib.rs:30-33`](../crates/oms-mcp-server/src/lib.rs), [`protocol.rs:65-83`](../crates/oms-mcp-server/src/protocol.rs), handoff E2E [`native_entry_contract.rs:10570`](../crates/oms/tests/native_entry_contract.rs) | installer가 host 설정에 stdio 서버 등록([`integrations.rs:465, 782`](../crates/oms-command-lifecycle/src/integrations.rs)); 개정별 live 기록 없음 | P0 **R** 단일 개정 목록 |
| MCP resources·list_changed | 같은 개정; modern은 `subscriptions/listen`으로 전달 | Partially: ui:// resource list·read. Core `resources/templates/list`는 -32601, panel은 빈 목록. `listChanged:true`는 legacy era에서만 참 → R: core도 빈 목록. Modern `server/discover`는 listChanged를 광고하지 않고(`subscriptions/listen` 미제공) legacy initialize는 유지. Handoff 뒤 알림은 `initialize`를 거친 세션에만 | regression-test [`lib.rs:357-358`](../crates/oms-mcp-server/src/lib.rs), [`panel.rs:1629`](../crates/oms-mcp-server/src/panel.rs), [`native.rs:7915-7917`](../crates/oms-mcp-server/tests/native.rs) | 미확인 | P0 **R** 빈 templates, modern 광고 정직화, handoff 알림 범위 |
| MCP 부가 기능 | prompts·logging·completion·progress·pagination·sampling·roots·elicitation; 2026-07-28에서 Roots·Sampling·Logging deprecated | Unsupported(client capability 모양만 검사). Cancel은 Partially(대기 작업만 건너뜀) | code [`protocol.rs:24-54`](../crates/oms-mcp-server/src/protocol.rs), regression-test [`cancellation.rs:94-173`](../crates/oms-mcp-server/src/cancellation.rs) | 미확인 | P3 |
| MCP Tasks | ext-tasks schema 2026-07-28; get·update·cancel만, tasks/list·tasks/result 제거 ([overview](https://modelcontextprotocol.io/extensions/tasks/overview)) | Partially: `OMS_MCP_TASKS_EXTENSION=1`, core·modern·`oms_peer_start`만. #958 이후 `ask`·`consult`·`advise` 시작에 한정한다. tasks/update와 terminal cancel이 빈 ack 대신 -32602 → R: update와 terminal·unsupervised cancel을 ack, supervised running만 cancel receipt | protocol-contract [`lib.rs:356-370, 460-481`](../crates/oms-mcp-server/src/lib.rs), [`peer.rs:1500-1512`](../crates/oms-mcp-server/src/peer.rs) | CC 2.1.304+ tasks/get polling; Cx 0.177 미지원·Task 응답 거부; agy 미입증 (12-11 비공개 분석) | P0 **R** ack 의미 정렬, opt-in 유지 |
| MCP Apps | ext-apps v2.1.0 Latest, spec 경로 2026-01-26 ([overview](https://modelcontextprotocol.io/extensions/apps/overview)) | Implemented(metadata·bridge): ui:// 3종, `_meta.ui`, view bridge. Ui extension 협상 없음, visibility는 metadata뿐, mcp-app profile에 쓰기 도구 포함 | regression-test(node fake host, graph는 [`offline_graph.cjs`](../crates/oms-command-graph/tests/offline_graph.cjs)); live host NOT_RUN | Claude: overview는 지원, client matrix와 상충; Cx·ChatGPT 미기재; agy 미확인 | P2 |
| MCP Streamable HTTP·authorization | 2026-07-28 core, OAuth 2.1 draft-13 pin ([transport](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)) | Unsupported·Not applicable: stdio 전용, 원격은 `ssh -T` | code [`mcp_config.json`](../plugins/oms-app/mcp_config.json) | — | P3 listener·OAuth 경계 |
| A2A | 1.0.0 "Latest Released Version", 2026-12-14 재조회; 날짜·1.0.1은 2차 확인 없음 ([spec](https://a2a-protocol.org/latest/specification/)) | Unsupported. 읽기 전용 Agent Card·loopback bridge는 Superseded(39ac48b68 추가, 34e4a42da 제거) | docs-only [CHANGELOG](../CHANGELOG.md), Jira subset [설계](PLATFORM-API-ARCHITECTURE.md#jira의-최소-계약) | 네 provider 미확인 | P3 Jira PIPE-09 전 보류 |
| ACP | `protocolVersion` 1(정수 major, [initialization](https://agentclientprotocol.com/protocol/v1/initialization)); stable 표기 없음, v2 draft·preview 상충; 2026-12-14 재조회(v1 initialization은 리뷰어도 확인) | Planned(RF-02·AH-04). 재사용 기반: raw duplex reactor, bounded JSON-RPC client → R: Partially. `oms doctor --acp-probe`(initialize만)와 agy용 opt-in 읽기 전용 v1 transport(`OMS_PROVIDER_ACP=antigravity`) | docs-only [RF-02](RESEARCH-FOLLOWUPS.md#5-rf-02--선택적-acp-v1-provider-하나), [AH-04](AGENT-HARNESS-WORK-PACKETS.md#6-ah-04--acp-v1-client-하나-조건부-rf-02-활성화); code [`process.rs:85-88`](../crates/oms-supervisor/src/process.rs); R: fake agent regression-test | agy native `agy acp --stdio`(§3.10 노트); gemini `--acp`는 문서만; Cx·CC·Pi native 없음, adapter만 | P1 **R** probe·transport; 쓰기·resume·두 번째 agent는 소비자 뒤 |
| Open Responses | spec 2026-04-24 "Current", 성숙도 표기 없음, LF Projects ([site](https://www.openresponses.org/)) | Partially: 실험 loopback gateway가 `/v1/responses` 전달·`/v1/messages` 번역. Stateless, chunked 거절, upstream 오류를 자체 error로 교체 | code [`gateway.rs:254-273, 364-440`](../crates/oms-command-providers-skills/src/gateway.rs), [`messages.rs`](../crates/oms-command-providers-skills/src/messages.rs); 시험 없음 | Pi가 `openai-responses`로 gateway 소비; provider 지원은 로고뿐 | P1 fake Backend 시험 |
| AG-UI | 1.0 stable·frozen, 2026-09-30 공지; MIT, CopilotKit ([docs](https://docs.ag-ui.com/)) | Unsupported(원천 데이터만, §4.4) | — | agy 1st-party adopter; Claude Agent SDK community; Cx·CC·Pi 미기재 | P2 canonical projection 뒤 |
| A2UI | v1.0 stable, 2026-11-11 ([site](https://a2ui.org/)) | Not applicable: Lead는 text만 반환 | — | MCP Apps 경유만 | P3 |
| IBM Agent Communication Protocol | A2A로 병합(2025-08, 3rd-party 근거) | Not applicable | — | — | P3 |
| Agent Protocol | 2024년부터 비활성(독립 guide) ([site](https://agentprotocol.ai/)) | Unsupported(agent-supervisor CLI가 유사) | — | — | P3 |

### 3.2 Discovery and networking

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| MCP Registry (server.json) | v1.8.30 Latest(연도 추론), "Preview" 문구는 낡음 ([repo](https://github.com/modelcontextprotocol/registry)) | Unsupported | — | — | P3 게시는 별도 승인 |
| A2A Agent Card | 1.0.0 §8.2 `/.well-known/agent-card.json` | Superseded(제거된 bridge가 HTTP+JSON 1.0 카드 제공) | docs-only [CHANGELOG](../CHANGELOG.md) | — | P3 A2A와 함께 |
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
| JSON-RPC 2.0 | 2.0 ([spec](https://www.jsonrpc.org/specification)) | Implemented(MCP server). Client는 5개 이상 code-only, broker는 `jsonrpc` 필드 생략 | protocol-contract [`protocol.rs:113-218`](../crates/oms-mcp-server/src/protocol.rs) | Cx app-server는 독자 JSON-RPC | P2 공유 codec(§5) |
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
| TLS client | RFC 8446 | Implemented: gateway는 `/usr/bin/curl --proto =https --tlsv1.2`, env 비움. Intake curl은 PATH 해석, TLS 하한 없음, env 상속 → R: intake도 `--tlsv1.2`, loopback http는 `--noproxy *`. `--proto`는 이미 URL scheme별(7a4e74516). PATH 해석·env 상속은 의도적으로 유지 | code [`https.rs:190-213`](../crates/oms-command-providers-skills/src/https.rs), [`transport.rs:720-741`](../crates/oms-command-intake/src/transport.rs) | — | P0 **R** intake TLS 하한 |
| HMAC | RFC 2104·4231 | Implemented: Linear 서명 상수 시간 비교, 60초 창 | conformance-test(RFC 4231 case 1·2·6, primitive만) [`crypto.rs:122-215`](../crates/oms-command-intake/src/crypto.rs) | — | 유지 |
| RFC 8705, 8693, 9449, 9728 | Standards Track | Not applicable: 로컬 대응물은 SSH key, gateway capability 하향, stdin nonce·SO_PEERCRED | code [`services_dispatch.rs:18-38`](../crates/oms/src/services_dispatch.rs) | — | P3 |
| RFC 9396 RAR | 2023 | Not applicable: consult grant {targets, max_calls}, role, `--scope`가 유사 | code [`auto_consult.rs:42-51`](../crates/oms-command-peer/src/auto_consult.rs) | — | P2 grant를 RAR 모양으로(§7) |
| SPIFFE, DID, VC 2.0, SCIM 2.0 | CNCF Graduated / W3C REC·CR / REC / RFC 7643·7644 | Not applicable(agent identity는 env 주장) | — | — | P3 |
| WIMSE AIMS, agent-grants, AuthZEN COAZ | IETF WG draft / individual draft / OIDF WG draft | Not applicable(감시만) | — | — | P3 |
| 로컬 요구(자격 격리, 위임 범위, 최소 권한, 외부 공유) | 표준 없음 | Partially: override env 목록 7곳이 서로 다름, `--scope` opt-in, read seat 기본 web search, 외부 공유는 보낸 text만 검사 | regression-test [`account_binding.rs:18-36`](../crates/oms-command-panel/src/account_binding.rs), code [`delegate.rs:1176-1192`](../crates/oms-command-peer/src/delegate.rs) | Cx `--sandbox`, CC plan mode, agy `--sandbox`, Pi `--no-approve` | P1 override env 단일 표 |

### 3.6 Observability

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| W3C Trace Context L1 | REC 2021-11-23 ([TR](https://www.w3.org/TR/trace-context/)) | Partially: `OMS_TRACEPARENT`가 있을 때만 3개 writer가 저장. Root 미발급, 자식 전파 없음, tracestate·baggage 저장 거부(의도) → R: parser·validator가 `oms-context`의 `trace.rs` 하나를 씀. 상위 version(01–fe)의 뒤 필드 허용(§3.2.4) | code [`producer.rs:556-572`](../crates/oms-command-telemetry/src/store/producer.rs), [`storage.rs:561-599`](../crates/oms-command-operations/src/storage.rs), [`helpers.rs:92-128`](../crates/oms-command-state/src/helpers.rs); validator regression-test | 미확인 | P1 **R** 공유 helper, 다음 전파(N1) |
| Trace Context L2 | CRD 2024-03-28 | Not applicable(감시) | — | — | P3 |
| OpenTelemetry 1.63.0, OTLP 1.12.0 | OTLP trace·metric·log Stable ([OTLP](https://opentelemetry.io/docs/specs/otlp/)) | Unsupported: `otel-export`는 2d84f9a28에서 제거(30일 호출자 없음), OTel crate 없음 | docs-only [CHANGELOG](../CHANGELOG.md) | 미확인 | P3 소비자 전 부활 금지 |
| OTel GenAI semconv | semantic-conventions v1.45.0, genai repo v0.1.0, 대부분 Development ([repo](https://github.com/open-telemetry/semantic-conventions-genai)) | Partially(OMS 이름): provider, requested/served model, usage receipt, failure code, parent_attempt_id. 이름 대응표는 10233043a에서 제거 | regression-test [`usage.rs:43-63`](../crates/oms-command-telemetry/src/store/usage.rs), [`metrics.rs:234-260`](../crates/oms-command-telemetry/src/metrics.rs); code [`rules.rs:5-215`](../crates/oms-failure/src/rules.rs) | 미확인 | P2 읽기 전용 projection |
| OTel GenAI MCP 규약 | Development | Unsupported | — | — | P3 |
| OpenInference, OpenMetrics 1.0, OpenEnv | 버전 미상 / Prometheus text 0.0.4·OM 1.0 / early development | Unsupported | — | — | P3 |

### 3.7 Runtime, sandbox and HPC

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| OCI Image·Distribution·Runtime | v1.1.1 2025-03-03 / v1.1.1 2025-01-29 / v1.3.0 2025-11-04 ([OCI](https://opencontainers.org/)) | Unsupported: Apptainer는 로컬 SIF만(`docker://` 거부). `isolated` Docker/Podman profile은 선언만, readiness 항상 false | regression-test [`backend.rs:46-75, 193`](../crates/oms-runtime/src/backend.rs), [`services_apptainer.rs:17-26`](../crates/oms/src/services_apptainer.rs) | — | P2 선언 전용 profile 정리 |
| OpenSandbox | 1.3.1, 2026-12-14 ([repo](https://github.com/alibaba/OpenSandbox)) | Unsupported: opt-in bwrap·sandbox-exec wrapper(기본 꺼짐, network 허용 고정) | regression-test [`sandbox.rs:148, 233`](../crates/oms-supervisor/src/sandbox.rs) | Cx·agy `--sandbox`, CC plan mode | P3 AH-06 대비 평가 |
| Kubernetes agent-sandbox | v1.0.14, 2026-12-10 | Unsupported | — | — | P3 |
| GA4GH TES | v1.1 Approved 2022-11-15 ([product](https://www.ga4gh.org/product/task-execution-service-tes/)) | Unsupported: supervisor job, ssh-adapter, slurm-submit가 개념 유사 | regression-test [`command.rs:686-724`](../crates/oms-supervisor/src/command.rs), [`ssh_adapter.rs:36`](../crates/oms-runtime/src/ssh_adapter.rs) | — | P3 |
| GA4GH WES·DRS·TRS, CWL, DRMAA | v1.1.0 / v1.5 / v2.0.2; CWL v1.2.0(repo v1.2.1, 상충); DRMAA 2.2 GFD-R-P.231 | Unsupported(TRS는 Not applicable). Sweep plan은 sbatch-array·hydra text만 출력 | code [`experiment.rs:2243`](../crates/oms-runtime/src/experiment.rs), regression-test [`ledger.rs:135-165`](../crates/oms-command-slurm-submit/src/ledger.rs) | — | P3 |

### 3.8 Research provenance and supply chain

| 표준 | 버전·성숙도 (출처) | OMS 지원 | 증거 | Native provider | 우선순위·조치 |
|---|---|---|---|---|---|
| W3C PROV-O·PROV-DM | REC 2013-04-30 ([TR](https://www.w3.org/TR/prov-o/)) | Unsupported: capsule이 Activity·Entity·Agent 개념에 맞지만 digest 일부가 16·32-hex prefix | 개념 anchor [`capsule.rs:68-122, 432-468`](../crates/oms-command-state/src/capsule.rs) | — | P2 exec-snapshot digest 기록 |
| RO-Crate | 1.3 Recommendation(2026-06-22, 최신 long-term), 1.2 stable(2025-06-04) ([spec](https://www.researchobject.org/ro-crate/specification)) | Unsupported(`ro-crate-metadata.json` 없음) → R: `oms run capsule show ID --ro-crate`가 1.3 JSON-LD를 stdout에 출력, 파일 쓰기 없음 | code [`capsule.rs:13, 370-373`](../crates/oms-command-state/src/capsule.rs); capsule에 `#[test]` 없음; R: 단위 시험 3개·CLI fixture·smoke | — | P1 **R** 읽기 전용 export |
| Process Run Crate (WRROC) | 0.6, RO-Crate 1.3 확장; 0.5는 1.1 확장, 1.2 기반 판 없음 ([profile](https://w3id.org/ro/wfrun/process/0.6)) | Unsupported → R: 실행 파일과 종료 코드가 확인되면 같은 export의 root가 `process/0.6`을 `conformsTo`로 선언. 1.2 crate는 0.6을 실을 수 없어 1.3을 씀 | R: 위와 같음 | — | P1 **R** 같은 PR |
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

| 항목 | 부족한 기능 | 대체 가능한 OMS 구성요소 | dependency·필요한 conformance 시험 | 사용자 가치 |
|---|---|---|---|---|
| MCP core·resources (P0) | R: core 2025-11-25, core templates 응답, modern 광고 정직화, handoff 알림 범위. 남음: modern `subscriptions/listen` | 없음(정합 수정) | 없음 · MCP conformance `core`·`backcompat`(server suite가 stdio를 받는지 미확인) | 2025-11-25 host가 다운그레이드 없이 붙고 광고와 전달이 일치 |
| MCP Tasks (P0) | R: update·cancel ack. 남음: notifications/tasks, panel profile, grant 기반 자문과의 연동(N4, §7) | `oms_peer_result` polling의 modern 경로 | 없음 · conformance `extensions` | 긴 peer 작업을 표준 task로 추적. CC 세션 전환 custody 위험 때문에 기본 활성화는 보류 |
| TLS client (P0) | R: intake TLS 하한, loopback http의 proxy 우회. 고정 경로·env 정리는 test spy·proxy/CA env 때문에 하지 않음 | curl transport 2개 → 1개(§5) | 없음 · 해당 없음 | Linear 응답 전송이 gateway와 같은 하한 |
| W3C Trace Context (P1) | R: 공유 parser. 남음: 전파, root 발급(emitter 없음) | R: parser 3개·validator 5개 → helper 하나(저장 행 규칙은 site별 adapter) | 없음 · W3C 예시 vector | 중첩 peer 호출을 한 trace로 연결 |
| ACP (P1) | R: agy 읽기 전용 client가 일회용 worktree에서 실행하고 광고된 mode를 확인한다. 권한 요청에는 `reject_once` 또는 취소로 응답하고 fs·terminal 요청에는 -32601을 반환한다. 남음: 쓰기, resume, model 선택, 두 번째 agent | agy print-mode transport(opt-in 대안, 기본 유지) | SDK crate 없음 · fake ACP agent(R6) | 실행 중 permission·update를 표준으로 받음 |
| RO-Crate·Process Run Crate (P1) | R: metadata export(1.3 + PRC 0.6) | 없음(추가 projection) | 없음 · rocrate-validator 0.14.0은 수정 전 출력에만 실행(§8) | ML run 결과를 RO-Crate 도구·저장소로 전달 |
| Open Responses (P1) | wire 시험, 오류 event 보존, chunked 요청, state | 없음 | 없음 · compliance 17개 중 stateless 부분, quota를 쓰지 않는 fake Backend | `oms harness pi·claude` 회귀 방지 |
| RFC 6750·로컬 자격 격리 (P1) | gateway 403 시험, override env 단일 표 | override env 목록 7곳 | 없음 · 해당 없음 | 자식 agent로 다른 계정 자격이 새지 않음 |

이전 agy ACP 조사 기록(2026-12-14, agy 1.5.30 수동 관측): `agy acp --stdio`가 initialize에 `protocolVersion` 1, `loadSession` true, sessionCapabilities
(resume, close, load, list, additionalDirectories, fork), `mcpCapabilities.http` true, authMethods 3개로 응답했다(R4 probe가 재현). 기존 login으로
`session/new`가 됐고, 답은 `agent_message_chunk`로 흘렀으며, `session/prompt` 응답에 `stopReason`과 `usage` 객체가 있었다(`usage`는 v1
schema 밖). 기본 mode에서 파일 읽기는 permission을 묻지 않았다. Mode는 default, accept-edits, auto, plan이 있다.

## 4. 기존 코드와 표준 매핑

### 4.1 MCP Tasks와 `oms_peer_*`

| MCP Tasks | OMS 구성요소 | 차이 |
|---|---|---|
| tools/call → task 결과 | `oms_peer_start`, 협상 시 [`lib.rs:557-571`](../crates/oms-mcp-server/src/lib.rs) | 같은 repo·opt-in 한정. #958 이후 `ask`·`consult`·`advise`만 해당한다. `auto_*` 연동은 N4에서 검토한다. |
| tasks/get(`pollIntervalMs` 5000) | `oms_peer_result` wait_seconds 0-50·after cursor [`tools.json:395-417`](../crates/oms-mcp-server/src/tools.json), snapshot [`peer.rs:1424-1499`](../crates/oms-mcp-server/src/peer.rs) | long-poll과 cursor는 OMS 고유 |
| 없음 | `oms_peer_result ids[]` 첫 완료 대기 | client가 여러 task를 polling |
| tasks/list(제거됨) | `oms_peer_operations` repo별 20행 [`tools.json:452`](../crates/oms-mcp-server/src/tools.json) | tasks/list로 노출하지 않음 |
| tasks/cancel(ack, 협력적) | cancel-request → cancel-observed receipt [`peer.rs:1508-1521, 2058-2075`](../crates/oms-mcp-server/src/peer.rs) | **R**: terminal·unsupervised task는 receipt 없이 ack, supervised running만 receipt, 모르는 id는 -32602 |
| tasks/update(ack, 모르는 key 무시) | 없음(입력 요청을 내지 않음) | **R**: 알려진 task와 object `inputResponses`에 ack, 누락·비객체는 -32602(schema 필수) |
| status failed | stalled peer → failed, -32603 [`peer.rs:1446-1457`](../crates/oms-mcp-server/src/peer.rs) | 일치 |
| input_required | 생성 안 함; 승인은 `oms_list_approvals`·`oms_decide_approval` | digest·version에 묶인 지속 승인 |

### 4.2 A2A와 attempt ledger, receipt, thread·Room, intake

- **Task.id:** operation id(`kind-stamp-hex`)와 `attempt_id`. 가깝다.
- **TaskState:** attempt ledger 13개 상태 [`lib.rs:224-236`](../crates/oms-command-operations/src/lib.rs),
  전이 [`projection.rs:14-75`](../crates/oms-command-operations/src/projection.rs). SUBMITTED→`queued`,
  WORKING→`starting`·`working`·`verifying`·`review`, INPUT_REQUIRED→`waiting_input`(생산자 미추적),
  AUTH_REQUIRED→없음(`waiting_approval`은 사람 권한, [`approvals.rs:12-23`](../crates/oms-command-operations/src/approvals.rs)),
  COMPLETED→`done`(protocol 완료는 제품 성공이 아님), CANCELED→cancel-observed 뒤 `cancelled`,
  FAILED→`failed`·`timed_out`·`abandoned`, REJECTED→launch 거절 settlement
  [`auto_consult.rs:185-195`](../crates/oms-command-peer/src/auto_consult.rs). Receipt의 `outcome_unknown`
  [`command.rs:1008-1031`](../crates/oms-supervisor/src/command.rs)은 대응 상태가 없다(1.0.0 목록에는 UNSPECIFIED뿐).
- **Plan task:** ready·claimed·running·review·landing·blocked·done·cancelled
  [`engine.rs:27-36`](../crates/oms-command-plan/src/engine.rs). PIPE-09는 Jira adapter를
  Plan·Room·approval 위에 두므로 A2A Task의 backing 후보는 attempt보다 Plan이다.
- **contextId:** thread id [`thread.rs:12-49`](../crates/oms-command-peer/src/thread.rs), Room id
  [`model.rs:7-9`](../crates/oms-command-room/src/model.rs), intake `session_ref`
  [`model.rs:38-47`](../crates/oms-command-intake/src/model.rs). 모두 로컬에서 OMS가 발급한다.
- **Message·Artifact:** thread turn [`thread.rs:162-237`](../crates/oms-command-peer/src/thread.rs)은
  text만, artifact index row [`peer.rs:1916-1955`](../crates/oms-command-peer/src/peer.rs)는
  sha256·byte range는 있으나 parts·chunk가 없다.
- **Server ingress:** intake loopback listener와 Source trait
  [`serve.rs:1-28`](../crates/oms-command-intake/src/serve.rs), [`source.rs:125-237`](../crates/oms-command-intake/src/source.rs)가
  가장 나은 자리다. 동기 조회·결과 경로는 없다.

### 4.3 ACP와 `providers.rs` transport, supervisor duplex reactor

| ACP | OMS 구성요소 | 판정 |
|---|---|---|
| initialize | 정적 [capability 표](../config/provider-capabilities.json)와 `--help` probe; **R** doctor probe와 transport가 각각 보냄 | 런타임 근거 추가, 인코딩 2벌(§5) |
| session/new·prompt | `transport()`의 agent별 argv 분기 [`providers.rs:2029-2394`](../crates/oms-command-peer/src/providers.rs); **R** `OMS_PROVIDER_ACP`가 agy launch를 ACP로 옮김 | session 1개·text prompt 1개. mode를 광고했다면 prompt 전에 `default`를 확인하거나 `session/set_mode`로 요청한다. 기본 `--print` 경로는 유지한다. |
| session/update | Cx `--json`·CC stream-json StreamTap [`process.rs:20`](../crates/oms-command-peer/src/process.rs); **R** agy는 `agent_message_chunk` text만 답으로 모음 | Pi는 실행 중 관측 없음 |
| session/request_permission | argv로 사전 결정 [`providers.rs:2038-2095`](../crates/oms-command-peer/src/providers.rs); **R** turn 중 고유 ID의 `reject_once`를 선택할 수 없으면 취소 | allow 계열은 고르지 않음 |
| session/cancel | reactor stop, exit 130 [`process.rs:811`](../crates/oms-command-peer/src/process.rs); **R** `session/cancel` 뒤 5초 grace, 이후 reactor stop | protocol cancel 먼저 |
| session/load·resume | `OMS_RESUME_SESSION` argv [`providers.rs:2061`](../crates/oms-command-peer/src/providers.rs); **R** transport는 launch 전 거부 | capability가 있어도 미사용 |
| usage | provider별 관측 [`usage.rs:619, 659`](../crates/oms-command-peer/src/usage.rs); agy 응답의 `usage`는 v1 schema 밖 | **R** receipt는 미관측으로 정산한다. `usage`의 존재만으로 호출별 사용량을 확정하지 않는다. |
| transport | raw byte duplex [`process.rs:85-88, 671`](../crates/oms-supervisor/src/process.rs), JSON-RPC client [`mcp_probe.rs:43-97`](../crates/oms-command-lifecycle/src/mcp_probe.rs); **R** Team request와 같은 duplex loop 위 native driver, probe는 peer 요청에 -32601(MCP `ping`만 빈 결과) | 공유 codec 없음(§5) |

### 4.4 AG-UI와 panel snapshot, lifecycle ledger, lead stream

| AG-UI | OMS 원천 | 판정 |
|---|---|---|
| STATE_SNAPSHOT | dashboard snapshot과 `obs-v1` revision [`state_projection.rs:1682, 1893, 2471`](../crates/oms-command-state/src/state_projection.rs) | 좋음. TUI 경로 [`state.rs:672`](../crates/oms-panel-core/src/state.rs)는 revision 없음 |
| STATE_DELTA | EventLog text [`eventlog.rs:50`](../crates/oms-panel-core/src/eventlog.rs) | 약함, RFC 6902 없음 |
| RUN_STARTED·FINISHED | `attempt.created`·`state_changed` [`storage.rs:92`](../crates/oms-command-operations/src/storage.rs), [`projection.rs:334`](../crates/oms-command-operations/src/projection.rs) | 좋음 |
| TEXT_MESSAGE_* | lead-stream `kind=text` [`lead_observation.rs:350`](../crates/oms-command-peer/src/lead_observation.rs), [`lead_turns.rs:929`](../crates/oms-mcp-server/src/lead_turns.rs) | start·end framing 없음 |
| TOOL_CALL_* | `kind=tool` 표시 label [`lead_observation.rs:531`](../crates/oms-command-peer/src/lead_observation.rs) | id·args는 개인정보 때문에 없음 |
| 전달 | App 20초 polling, TUI `wakeup.sock` [`wakeup.rs:176`](../crates/oms-command-panel/src/wakeup.rs) | push 경로 없음 |

### 4.5 OTel GenAI와 telemetry 필드

| OTel | OMS 필드 | 판정 |
|---|---|---|
| `gen_ai.provider.name` | `provider`(claude·codex·antigravity·pi·local) [`producer.rs:194`](../crates/oms-command-telemetry/src/store/producer.rs) | 어휘가 다름 |
| `gen_ai.request.model` | requested·selected·fallback model; peer row는 producer를 우회해 model·family만 [`peer.rs:1084-1091`](../crates/oms-command-peer/src/peer.rs) | 이름 세 가지 |
| `gen_ai.response.model` | `served_model`는 reader만 있고 writer 없음 [`metrics.rs:234-260`](../crates/oms-command-telemetry/src/metrics.rs) | 거의 비어 있음 |
| `gen_ai.usage.*` | call_id별 usage receipt [`usage.rs:43-63`](../crates/oms-command-telemetry/src/store/usage.rs) | 이름 일치, cache 포함 여부는 `cache_in_input` |
| `error.type` | failure code [`rules.rs:5-215`](../crates/oms-failure/src/rules.rs) | 좋음 |
| span parent | `parent_attempt_id`(panel·consult·resume·retry) [`events.rs:431, 469, 845`](../crates/oms-command-operations/src/events.rs) | caller의 `OMS_ATTEMPT_ID`는 parent가 되지 않음 |
| traceparent | `OMS_TRACEPARENT` reader 3곳(**R** 공유 parser), setter 없음; 자식 env [`providers.rs:2868-2877`](../crates/oms-command-peer/src/providers.rs) | 전파 없음 |
| `gen_ai.agent.*`·`tool.name` | hook telemetry hash·tool_name [`lifecycle.rs:74-82`](../crates/oms-command-hooks/src/lifecycle.rs) | 기준 설치는 PostToolUse를 연결하지 않아 거의 생산되지 않음 |

### 4.6 PROV, RO-Crate, TES와 실행 기록

| 표준 개념 | OMS owner | 판정 |
|---|---|---|
| Process Run Crate `CreateAction`·File | run capsule `.oms/runs/<id>/` [`capsule.rs:13, 68-122, 432-468`](../crates/oms-command-state/src/capsule.rs) | 개념 일치. **R** `--ro-crate`가 `CreateAction`(instrument `#program`)과 bundle File을 냄; agent label은 내보내지 않음 |
| PROV wasGeneratedBy 조회 | `run capsule whence` [`capsule.rs:656-700`](../crates/oms-command-state/src/capsule.rs) | 개념 일치 |
| PROV Activity used | run ledger·input_identity [`ledger.rs:584-605`](../crates/oms-command-runs/src/ledger.rs) | digest의 digest |
| SoftwareSourceCode·in-toto material | exec-snapshot [`exec_snapshot.rs:210-224`](../crates/oms-runtime/src/exec_snapshot.rs) | 내용 주소 기반, 재사용 가능 |
| 저장소 간 provenance join | run spine [`spine.rs:1-18, 80-97`](../crates/oms-command-state/src/spine.rs) | 읽기 projection의 기반 |
| TES Task·state | supervisor job [`command.rs:686-724`](../crates/oms-supervisor/src/command.rs), runtime_state [`storage.rs:395-409`](../crates/oms-supervisor/src/storage.rs) | executor 1개, input·output 목록 없음 |
| TES 원격 backend | ssh-adapter probe·sync-bundle·exec·reconcile·cancel·collect [`ssh_adapter.rs:36, 531-600, 2899-2962`](../crates/oms-runtime/src/ssh_adapter.rs) | 개념만, HTTP API 아님 |
| DRMAA submit·status | slurm-submit intent → submitted → reconciled [`reconcile.rs:124`](../crates/oms-command-slurm-submit/src/reconcile.rs) | 약함, Slurm만 |

## 5. 중복과 제거 후보

| 구성요소 | 대체 표준·native 기능 | 결정 |
|---|---|---|
| 4개 이상의 task 유사 상태 어휘: attempt 13개, Plan, supervisor runtime_state, MCP task, approvals, cancel outcome, #958의 grant 호출 상태 | §4.2 mapping 하나와 이름 붙인 상태 분류 | 보류(P2): 저장소는 custody가 달라 합치지 않음. 분류와 cancel-outcome enum은 projection으로 |
| 복사된 attempt state machine [`attempt-bundle projection.rs:14-75`](../crates/oms-command-attempt-bundle/src/projection.rs)·operations `projection.rs:14-75` | 단일 정의 하나(operations는 이미 attempt-bundle에 의존) | **R에서 제거**: [`oms-command-attempt-bundle/src/lifecycle.rs`](../crates/oms-command-attempt-bundle/src/lifecycle.rs) 하나, operations는 re-export |
| traceparent parser 3개·validator 5개 | [`oms-context/src/trace.rs`](../crates/oms-context/src/trace.rs) | **R에서 제거**: env parser 3개는 원래 같은 입력을 받았고 차이는 저장 행 규칙(telemetry는 `trace_flags` 필수, state는 null parent 거부)이라 site별 adapter로 남김 |
| JSON-RPC client 5개 이상: [`broker.rs:86`](../crates/oms-command-providers-skills/src/broker.rs), [`mcp_probe.rs:194-205, 237, 267-278`](../crates/oms-command-lifecycle/src/mcp_probe.rs), [`models.rs:321`](../crates/oms-command-providers-skills/src/models.rs), [`notify.rs:111-260`](../crates/oms-command-hooks/src/notify.rs) | 공유 bounded codec | 보류(P2): transport·peer-credential 보장이 다름. ACP client(R6)가 codec보다 먼저 들어와 복사본이 하나 늘었다(다음 행) |
| ACP initialize 인코딩 2벌: doctor probe([`mcp_probe.rs`](../crates/oms-command-lifecycle/src/mcp_probe.rs), `oms-command-lifecycle`)와 transport([`oms-command-peer/src/acp.rs`](../crates/oms-command-peer/src/acp.rs)) | 공유 ACP codec 하나 | 알려진 작은 중복(**R**): 두 crate가 함께 의존하는 하위 crate에 ACP·JSON-RPC codec이 아직 없다. 후속: P2 codec을 만들 때 둘을 옮기고 golden 하나로 고정 |
| HTTP/1.x parser 2개: [`serve.rs:286-300`](../crates/oms-command-intake/src/serve.rs), [`gateway.rs:178-245`](../crates/oms-command-providers-skills/src/gateway.rs) | 공유 bounded parser | 유지(P3): 보안 민감, 인증 방식이 다름. gateway 시험이 먼저 |
| Bounded curl HTTPS client 2개: [`transport.rs:720-741`](../crates/oms-command-intake/src/transport.rs), [`https.rs:190-213`](../crates/oms-command-providers-skills/src/https.rs) | 공유 curl-config transport | 보류(P2): 응답 처리(JSON·SSE)가 다름. R2는 TLS 하한만 맞춤 |
| Credential-override env 목록 7곳 표류(`account_binding.rs:18-36`, `providers.rs:703-707`, `connect.rs:2088-2100`, `claude_lead_usage.rs:12-20`, `harness.rs:349-360`, `broker.rs:9-16`, `statusline.rs:810-816`) | 기존 crate의 공유 상수 표 | 보류(P1 다음 PR): 4개 crate의 launch env를 바꾸므로 coverage 시험부터 |
| `skills.manifest.json`의 `triggers`·`reason` | SKILL.md description 기반 native 활성화 | 보류(P2): `reason`은 읽는 코드 없음, `triggers`는 기본 꺼진 `OMS_SKILL_HINTS`만 사용. fingerprint가 한 번 바뀜 |
| conversation ui:// 별칭 48개(v1–v48), #958 이후 [v50](../crates/oms-mcp-server/src/panel.rs)과 별칭 49개(v1–v49) | 현재 URI 하나와 version parse | 보류(P2): 과거 URI 읽기 시험을 유지하고 범위 확인 후 정리 |
| vendor `_meta` 중복(`openai/*`, `com.google.antigravity/ui`, `window.openai` fallback) | MCP Apps `_meta.ui.resourceUri` | 유지: host live 검증 NOT_RUN |
| state projection pipeline 2개 [`state_projection.rs:1919`](../crates/oms-command-state/src/state_projection.rs)·[`state.rs:672`](../crates/oms-panel-core/src/state.rs) | canonical projection 하나 | 보류(P2): 교차 surface parity 시험부터, AG-UI의 전제 |
| test 전용 JSON Schema subset | 2020-12 validator crate | 보류: dependency 승인 필요. 그 전에 미지원 keyword를 실패로(P2) |
| grant에 귀속된 `oms_peer_start`의 `auto_*` | MCP Tasks 의미 | P1 후속(N4). 원래 세션과 수신 기록을 보존하는 방식이 검증될 때까지 별도 계약 유지(§7) |
| 선언 전용 `isolated`·`remote` profile | Apptainer, ssh-adapter | 보류(P2): producer 없음, readiness 항상 false |

## 6. 로드맵

각 PR은 최신 main 기준 한 단계이고 `scripts/check.sh --affected`와 `./verify`를 통과해야
한다. 모의 시험은 fake peer·stub·fixture, 실제 provider 시험은 계정·비용 권한이 있는 별도
integration이다. 따로 적지 않으면 이행 없음, 저장 형식 불변, 단일 PR revert로 롤백한다.
R1–R6은 한 통합 PR에서 검토한 구현 단위다. 아래 검증은 통합본의 회귀 시험 범위를 기록한다. N 항목은 후속 제안이다.

### P0 (이번 라운드)

**R1 MCP 정합** (`oms/fix/mcp-2026-conformance`)
- 구현: `PROTOCOLS` 하나(2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26)를 core와 panel이 함께 쓰고 `PANEL_PROTOCOLS`는 없앴다.
  Core `resources/templates/list`는 빈 목록. 2026-07-28 capabilities는 `{"tools":{},"resources":{"subscribe":false}}`(`subscriptions/listen`
  미제공이라 listChanged 없음), legacy initialize는 `listChanged:true` 유지. Tasks는 opt-in 유지: tasks/update는 알려진 task와 object
  `inputResponses`에 ack, tasks/cancel은 terminal이거나 supervised cancel이 없는 task에 receipt 없이 ack(ext-tasks는 중단 의무 없이 ack만 요구).
- Handoff: 리뷰 후속으로 `list_changed` 알림을 `initialize`(legacy 개정)를 거친 사실이 확인된 세션에만 보낸다(`announce_list_changes`가 server
  method, [`main.rs`](../crates/oms/src/main.rs)는 협상 개정이 없으면 빈 값을 넘김). Modern 전용 client는 요청하지 않은 알림을 받지 않는다. 구버전이 보낸 기본값 `2025-06-18`만으로 초기화를 확인할 수 없으면 버전은 유지하되 알림은 생략한다.
- 파일: `crates/oms-mcp-server/`의 `src/lib.rs`, `src/peer.rs`, [native.rs](../crates/oms-mcp-server/tests/native.rs), [protocol-cases.json](../crates/oms-mcp-server/tests/protocol-cases.json), [README](../crates/oms-mcp-server/README.md),
  `main.rs`와 관련 문서. 시험: discovery·`peer_status_tasks`·`handoff_protocols` scenario와 golden 갱신. 호환: 2025-06-18 경로 불변, 2025-11-25 host만 응답 개정이 바뀜.
- 회귀 시험 범위는 발견, 협상, Tasks, 인계, 프로토콜 응답 fixture이다.

**R2 intake curl TLS 하한** (`oms/fix/intake-curl-tls`)
- 구현: `post_json_bearer`가 scheme별 인자 뒤에 `--tlsv1.2`를 넣는다(TLS 연결에만 적용, Ubuntu 20.04 curl 7.68도 하한으로 해석; 추론).
  Loopback HTTP는 `--noproxy`로 프록시를 건너뛴다. `localhost`를 지정하면 `--resolve`로 같은 포트의 IPv4·IPv6 루프백 주소에 고정한다. HTTPS는 기존 프록시 설정을 유지한다.
  전제 일부는 낡았다: `--proto`는 이미 URL scheme별(`=https`, loopback만 `=http`, 7a4e74516 #659)이었다.
- 파일: [`transport.rs`](../crates/oms-command-intake/src/transport.rs), [`intake_contract.rs`](../crates/oms-command-intake/tests/intake_contract.rs)(모든 curl
  호출에 scheme과 맞는 `--proto` 하나, `--tlsv1.2`, loopback에만 `--noproxy`; https 직접 호출, loopback 위장 URL 거부), [INTAKE](INTAKE.md).
- 하지 않은 것: `/usr/bin/curl` 고정(PATH 앞 test spy를 우회), env 비우기(https의 proxy·CA env 필요).
- 회귀 시험 범위는 curl 인자, 로컬 전송 및 HTTP 주소 검증이다.

### P1

**R3 단일 attempt state machine과 공유 traceparent helper** (`oms/refactor/shared-attempt-trace-helpers`, 이번 라운드)
- 구현: 같은 내용이던 `state`·`terminal`·`transition`을 [`oms-command-attempt-bundle/src/lifecycle.rs`](../crates/oms-command-attempt-bundle/src/lifecycle.rs)로 옮기고 operations
  `projection.rs`는 re-export한다. W3C helper [`oms-context/src/trace.rs`](../crates/oms-context/src/trace.rs)(`parse_traceparent`, `persisted_valid`, 필드 이름 목록)를
  env parser 3곳과 저장 행 validator 전부가 쓴다. 저장 필드 이름·모양 불변.
- 동작 변경: 상위 version(01–fe) 뒤의 `-…` 필드를 받는다(§3.2.4, W3C 시험 `0xcc`와 일치). Version 00의 추가 필드, `ff`, 대문자, all-zero
  id는 계속 거부. Traceparent를 내보내는 코드는 아직 없다. 시험: §3.2.3 예시·경계 vector, `ref_and_trace_edges`·telemetry validator 확장.
- 회귀 시험 범위는 Trace Context 경계값과 기존 ledger 전이 시험이다.

**R4 `oms doctor` ACP initialize probe** (`oms/feat/acp-initialize-probe`, 이번 라운드)
- 구현: `oms doctor --acp-probe antigravity|gemini`(`agy`도 받음)가 `agy acp --stdio --disable-telemetry` 또는 `gemini --acp`를 비공개 scratch dir에서 20초
  deadline으로 띄워 `initialize`(version 1, fs·terminal false) 하나만 보내고 `protocolVersion`, `agentCapabilities`, `authMethods`, `agentInfo`를
  JSON(`kind` `oms-doctor-acp-probe`, canonical `provider`)으로 낸다. `reported`에는 확장 메타데이터를 뺀 기능 정보와 인증 방식 및 에이전트의 식별 필드만 표시한다. JSON-RPC 2.0 및 ACP 1을 확인한다. Env는 HOME, PATH, LANG, LC_ALL, TMPDIR,
  `XDG_{CONFIG,DATA,STATE,CACHE}_HOME`만 넘긴다. codex·claude·pi는 native ACP server가 없어 거부.
- 파일: [`mcp_probe.rs`](../crates/oms-command-lifecycle/src/mcp_probe.rs)(공유 `Session::start`, peer 요청에 -32601, MCP `ping`만 빈 결과), [`doctor.rs`](../crates/oms-command-lifecycle/src/doctor.rs),
  [`cli.rs`](../crates/oms-command-lifecycle/src/cli.rs), [COMPONENTS](COMPONENTS.md). 시험: fake agent 단위 시험. 이전 조사에서는 agy 1.5.30의 종료 코드 0을 기록했다. 통합 검증은 모의 에이전트를 사용한다.
- 회귀 시험 범위는 모의 initialize, 버전 오류, 요청 거절과 시간 제한이다.

**R5 RO-Crate·Process Run Crate export** (`oms/feat/capsule-ro-crate`, 이번 라운드)
- 구현: `oms run capsule show ID --ro-crate`가 bundle을 root(`./`)로 한 RO-Crate 1.3 JSON-LD를 stdout에 내고 파일은 쓰지 않는다. Root
  `conformsTo`는 실행 파일과 종료 코드가 확인된 경우에만 Process Run Crate 0.6을 가리킨다. 0.6은 1.3을, 0.5는 1.1을 확장하므로 1.2 crate는 0.6을 실을 수 없다. 내보내는 term 31개는
  1.2·1.3 context에서 IRI가 같다. Bundle 파일은 File(`contentSize`), 입력·출력은 `#config-N`·`#output-N`(`alternateName`), 실행은
  `CreateAction`(instrument `#program` SoftwareApplication, 시간, Completed·Failed). 64-hex만 `sha256`, 16·32-hex prefix는 `PropertyValue`
  identifier. 실행 파일은 argv[0]에서 가져오고, 누락되면 instrument를 생략한다. 확인된 커밋은 별도 `#source`에 둔다. Agent label, cwd, host는 내보내지 않고 license는 text다.
- 파일: [`capsule.rs`](../crates/oms-command-state/src/capsule.rs), [COMPONENTS](COMPONENTS.md), [`bsd-portability-smoke.sh`](../tests/bsd-portability-smoke.sh). 시험 범위는 단위 시험 3개, CLI fixture와 BSD smoke이다.
- 회귀 시험 범위는 기록된 도구와 커밋 분리, 해시 길이, symlink 제외와 CLI 출력이다.

**R6 opt-in 읽기 전용 agy ACP v1 transport** (`oms/feat/agy-acp-transport`, 이번 라운드)
- `OMS_PROVIDER_ACP=antigravity` 또는 `OMS_PROVIDER_ACP=agy`를 지정하면 해당 provider의 읽기 요청에
  `agy acp --stdio --sandbox --disable-telemetry --add-dir <cwd>`를 사용한다. 기본 실행은
  `agy --print`를 유지한다. ACP는 stdio로 새 세션 하나와 텍스트 prompt 하나만 처리한다.
- 호출자는 일회용 repository worktree를 준비한다. 실행기는 원래 checkout과 작업 디렉터리의
  실제 경로가 같으면 시작을 거부한다. 기본 mode에서도 파일 읽기는 권한 요청 없이 가능했다(§3.10).
  `--sandbox`, mode 확인과 권한 요청 거절은 이 격리를 보완한다.
- 자식 실행 뒤 `initialize`에서 v1을 확인하지 못하면 세션을 열거나 prompt를 보내지 않는다.
  `session/new`가 mode를 보고하면 agy 1.5.30에서 관측한 승인 요청 mode `default`를 확인한다.
  다른 mode라면 agent가 `default`를 제공하고 `session/set_mode`가 성공해야 prompt를 보낸다.
  보고된 mode를 읽지 못하면 중단한다. mode가 제공되지 않으면 `unadvertised`로 기록하고 진행한다.
  실행 중 `current_mode_update`에서 mode가 `default`를 벗어나거나 읽을 수 없으면 turn을 취소한다.
- `session/request_permission`에는 고유한 ID로 식별되는 `reject_once`만 선택한다. 없거나 모호하면
  취소한다. 답은 `agent_message_chunk`의 텍스트만 모은다. 성공에는 `stopReason`이 `end_turn`이고
  입력 전송과 출력 EOF가 확인되며 프로세스 정리가 완료되어야 한다.
- 성공한 호출에서도 진단에 협상 버전, 허용 목록에 있는 capability 이름, 세션 ID의 SHA-256 앞 12자리와 mode를 남긴다.
  ACP 세션 ID를 누적 사용량 차분 키로 사용하지 않는다. 호출 단위 사용량은 미관측으로 기록한다.
- 쓰기, resume, 모델·effort 지정, 다른 fallback 모델, typed output, Team request channel과
  검증되지 않은 provider의 ACP 요청은 프로세스 실행과 사용량 영수증 발급 전에 거부한다. 모델을 선택하는 역할 preset에는
  `--model provider-default`가 필요하다. 모델 고정이 필요한 자동 자문은 차감 전에 ACP 경로를 제외하고,
  비동기 쓰기는 요청 ID 예약 전에 거부한다.
- 파일: [`oms-command-peer/src/acp.rs`](../crates/oms-command-peer/src/acp.rs)(process 없는 상태 기계), [`providers.rs`](../crates/oms-command-peer/src/providers.rs)(선택·범위 검사·argv),
  [`process.rs`](../crates/oms-command-peer/src/process.rs)(`execute_acp`), [`oms/src/services_acp.rs`](../crates/oms/src/services_acp.rs)와 [`services_collab.rs`](../crates/oms/src/services_collab.rs)
  (Team request와 같은 duplex loop, cancel 5초·exit 3초 grace).
- 시험: 상태 기계 단위 시험(버전 불일치, 남의 session, permission 선택, 비 end_turn, EOF, cancel 경쟁)과 native host fake agent 시험.
  실제 agy는 계정·비용 권한이 있는 integration만. 롤백: env 해제. 소비자: [AH-04](AGENT-HARNESS-WORK-PACKETS.md#6-ah-04--acp-v1-client-하나-조건부-rf-02-활성화).
- 회귀 시험 범위는 모의 호스트의 mode 전환·거부, 진단 요약, 취소, 응답 순서, 입력과 출력 완료, 모델 고정과 쓰기 거절이다.

**N1 trace 전파와 caller parent.** peer 호출 자식에 attempt span 기반 `OMS_TRACEPARENT`, caller
`OMS_ATTEMPT_ID`를 `parent_attempt_id`로(panel·consult 우선 유지). R3 helper 재사용. 시험: 모의
contract test. 호환: 자식 env 추가. 롤백: revert. 소비자: lifecycle GC, Room scoping. OTLP는 다시 만들지 않는다.

**N2 credential-override env 단일 표.** 기존 crate의 상수 표 하나를 7곳이 읽는다. 시험: 소비자별
strip·refuse 집합이 표를 덮는지 단위 시험, 지금 빠진 key 포함. 롤백: revert.

**N3 gateway fake Backend 시험.** `Gateway::start`를 Backend trait stub로 구동해 SSE
`response.completed` 전달, `response.failed`, 잘못된 bearer·Origin·Host의 403, chunked 413을 확인한다.
Quota를 쓰지 않는다. 이 시험 전에는 Open Responses compliance를 주장하지 않는다.

**N4 자문 요청과 Tasks의 연동.** §7의 세션 구분과 신뢰 조건을 충족할 때만 opt-in 확장으로
검토한다. 모의 peer로 `tasks/get`·`tasks/cancel` 응답과 다른 세션의 접근 거부를 검증한다.
Task 형식을 흉내 낸 답변도 일반 텍스트로 남아야 한다. `oms consult` 출력과 grant 저장 형식은 유지한다.

### P2

| 단위 | 범위·재사용 | 시험(모의 / 실제) | 호환·롤백 | Gate |
|---|---|---|---|---|
| MCP outputSchema | structuredContent를 이미 내는 panel·snapshot 도구에 선언 | golden 확장 / 없음 | 추가만 | — |
| ui:// alias 정리 | 접두사·version parse 하나 | 과거 URI loop, v0·미래 version 음성 / 없음 | 모든 과거 URI 읽기 유지 | 이전 URI 호환성 검증 |
| MCP Apps 협상·vendor `_meta` | `io.modelcontextprotocol/ui` 읽기 | fake host / host live | vendor key 유지가 기본 | host별 live 증거 |
| Canonical projection → AG-UI | parity 시험 확장, 파생 필드를 하나씩 옮김, 이후 stdout JSONL projector | parity·golden / 없음 | 기존 JSON 유지 | 단일 projection |
| OTel GenAI projection | §4.5 읽기 전용 대응 | golden / 없음 | 저장 불변 | 명명된 소비자 |
| 상태 분류·cancel enum | `activity_rank` 옆 이름 붙인 분류 | 13개 상태 전수 / 없음 | 출력 동일 | — |
| JSON-RPC·ACP codec | `mcp_probe` 방식 공유, ACP initialize 2벌 통합 | 기존 doctor·harness·ACP 시험 / 없음 | 동작 동일 | 다음 ACP·JSON-RPC 소비자 전 |
| Schema·skills 정리 | 미지원 keyword fail-closed, manifest `triggers`·`reason` 제거, plugin schema provenance | 기존 parity·hook 시험 / 없음 | fingerprint 1회 변경 | — |
| Provenance 보강 | capsule·ledger에 exec-snapshot digest, unsigned in-toto Statement | runs 시험·packaging smoke / 없음 | env 없으면 출력 불변 | 서명은 승인 |
| Profile·AGENTS.md | 선언 전용 profile 정리, loader block inline | install·apply 시험 / 없음 | 기존 receipt 읽기 유지 | — |

### P3 (보류 결정)

- **A2A client·server:** 명명된 소비자(Jira PIPE-09)가 생길 때까지 보류. 앞선 card와 bridge는
  호출자가 없어 제거되었고(34e4a42da), server는 network trust boundary를 더한다.
  [AH-12](AGENT-HARNESS-WORK-PACKETS.md#14-ah-12--oms를-호출하는-표면-조건부)와
  [OMS-15](PLATFORM-API-ARCHITECTURE.md#11-oms-0116-추적-id와-구현-패킷의-연결)(Jira subset은 PIPE-09, 일반 federation은
  PIPE-11)를 따른다. 활성화 조건은 Plan·Room·approval 위 SendMessage·GetTask·CancelTask subset과 A2A TCK 해당 부분이다.
- **OTLP export:** 소비자 없이는 되살리지 않는다. Trace 전파(R3→N1)가 먼저다.
- **AG-UI:** canonical projection 하나가 생긴 뒤에만(P2 행).
- **Open Responses:** fake Backend 시험(N3) 전에는 compliance를 주장하지 않는다. WebSocket·state 시험은 설계상 불가.
- **OpenSandbox, OCI, Kubernetes, TES·WES·DRS·CWL·DRMAA, PROV 직렬화:** Apptainer, ssh-adapter,
  slurm-submit, capsule owner 대비로만 평가한다. 소비자 없는 새 backend는 만들지 않는다.
- **MCP Streamable HTTP·OAuth, MCP Registry 게시, Skills over MCP, A2UI:** listener·게시 승인과 소비자 필요.
- **SPDX·CycloneDX·SLSA 서명, CloudEvents·AsyncAPI·OpenAPI·gRPC, 공유 HTTP parser, identity 표준, commerce:** 감시만.

## 7. Native-first 전환과의 통합

[PR #958](https://github.com/eightmm/oh-my-setting/pull/958)이 기본 실행과
[세션 단위 협업](NATIVE-COLLABORATION.md)을 도입했다. 역할별 편집 제한과 위임
의무를 제거했고, 격리·승인·게시 권한은 기존 검사를 유지한다.

**현재 동작**

- [MCP 서버](../crates/oms-mcp-server/src/lib.rs)는 같은 저장소의 `oms_peer_start` 중
  `ask`·`consult`·`advise`로 시작한 작업만 협상에 따라 MCP Task로 내보낸다.
  `tasks/cancel`의 응답은 요청을 받았다는 뜻이다. 중단 여부는 `tasks/get`에서 확인한다.
- [`grant_args`](../crates/oms-mcp-server/src/peer.rs)는 `auto`, `auto_status`, `auto_result`,
  `auto_cancel`을 기존 `oms consult` 동작에 연결한다. MCP에서 grant를 만들지 않는다.
  `auto`는 `request_id`로 비동기 요청을 예약하고 `follow_up`, `peer_if_needed`를 지원한다.
  결과 수신과 취소에는 `request_id`와 원래 세션 주소를 확인한다. 해시된 주소는 같은 OS 사용자 안에서 전달 대상을
  구분한다. 동료가 반환한 JSON을 실행 영수증이나 MCP Task로 해석하지 않는다.
- [`status`](../crates/oms-command-peer/src/auto_consult/background.rs)는 정산 결과, 중단 증거,
  대기·취소 표시와 실행 여부로 호출 상태를 계산한다. 수신 확인(`acknowledged`)과 알림 해제
  (`dismissed`)는 독립적으로 기록한다. ACP는 기존 실행기와 사용량 기록을 공유한다. 별도 권한 저장소를 만들지 않는다.
- [관찰기](../crates/oms-command-hooks/src/observer.rs)는 로컬 hook에서 선택지를 안내한다.
  직접 모델을 실행하거나 승인 범위를 바꾸지 않는다. 호출·동시성·깊이·시간 한도, 제안 간격,
  공유 범위와 API 과금 허용은 기존 grant에서 관리한다. RAR과의 대응은 §3.5의 후속 제안이다.
- [명령과 Git 이동 검사](../crates/oms-command-hooks/src/guards.rs)는 유지한다.
  [설치 근거](../config/provider-capabilities.json)에서 Codex의 `tool_guard`가 `partial`인 이유는
  편집 후 문법 검사, Bash 실행 기록과 Stop 알림이다. Codex에 셸 명령 사전 차단이 설치되거나
  실제 호스트가 hook을 전달했다는 뜻은 아니다([AH-05](AGENT-HARNESS-WORK-PACKETS.md#7-ah-05--transport별-guard-coverage)).

**N4에서 검토할 대응**

| 현행 동작 | MCP Tasks 대응 후보 | 보존할 의미 |
|---|---|---|
| `auto` | `tools/call`에서 Task 반환 | 세션 귀속과 예약 차감 유지. `taskId`에 사용할 식별자는 미정 |
| `auto_result` | `tasks/get`으로 상태 조회 | 단순 조회와 답변 수신 확인을 구분 |
| `auto_cancel` | 실행 중인 요청만 `tasks/cancel` | 취소 요청과 완료를 구분. 끝난 요청은 알림만 해제 |
| `auto_status` | 개별 Task에 대응하지 않음 | 요청 ID 없이 grant 전체를 조회 |

`queued`·`running`·`cancelling`은 `working`, `done`은 `completed`, `cancelled`는 `cancelled`,
`failed`·`timed_out`은 `failed`가 후보다. `unknown`·`unsettled`의 대응은 미정이다.
세션 교체 후의 결과 귀속과 수신·알림 상태를 검증하기 전까지 Tasks는 opt-in으로 유지한다.

## 8. 미검증 항목과 남은 불확실성

- 공식 conformance suite(MCP conformance, A2A TCK, Open Responses compliance)는 실행하지 않았다.
  조사 요약은 MCP server suite를 `--url` 대상으로만 기록해 stdio 서버에 바로 쓸 수 있는지 모른다.
- MCP Apps의 host live 렌더링은 모든 host에서 NOT_RUN이다. Claude 지원은 Apps overview와
  client matrix가 서로 다르다.
- CC의 tasks/get polling과 Cx 0.177의 Task 응답 거부는 12-11 비공개 분석(`.oms` artifact)에서
  왔다. agy의 Tasks 지원은 입증되지 않았다.
- agy ACP는 initialize, session/new, prompt streaming, `stopReason`까지 관측했다. Turn 중 permission 거절과 cancel은 live 관측에
  없고(기본 mode의 읽기는 permission을 묻지 않음), `usage` 객체의 의미와 conversation id 동등성은 미확인이다. Gemini ACP(`gemini --acp`)는
  이 host에 gemini가 없어 문서 근거뿐이다. Cx·CC adapter는 설치되지 않았다.
- A2A·ACP 사양 사실은 다시 읽은 항목(§2) 외에는 독립 2차 확인이 없다. A2A 날짜와 1.0.1 여부, ACP v2의 draft·preview 상태도 미확인이다.
- MCP Tasks의 unsupervised cancel ack는 ext-tasks에 맞지만 예전의 명시적 거절 신호를 잃는다. Client가 ack 뒤 task를 잊으면
  legacy·non-POSIX peer가 보이지 않게 계속 돌 수 있다(tasks/get은 working, cancellation state none).
- RO-Crate: 리뷰어가 rocrate-validator 0.14.0을 수정 전 출력과 1.3 변형에 실행했고 최종 출력은 다시 검사하지 않았다. 남은 REQUIRED
  하나(`#source`에 `File` type 요구, ro-crate-1.3_38.1)는 data entity 규칙을 contextual entity에 적용한 validator 동작으로 보고 두었다.
  같은 validator에서 공식 PRC 0.6 예시도 REQUIRED 4개를 실패한다.
- 여러 GitHub release 날짜(MCP 2026-07-28 태그, Registry v1.8.30, OASF, SLIM, in-toto)는 연도를 추론했다.
  OTel GenAI 규약은 대부분 Development이고 MCP metric 안정성은 미확인이다.
- Native provider 칸 대부분은 조사하지 않았다. AGENTS.md 우선순위와 host별 skill 로드도 미확인이다.
- N4는 미구현이다. Claude Code 세션 교체 뒤의 Task 귀속은 재검증이 필요하다.
  [네이티브 협업](NATIVE-COLLABORATION.md)의 실제 계정 요금·인증, host의 실시간 알림,
  관측되지 않은 native 자식 상태와 실작업 성공률·지연 효과도 모의 시험으로 확정할 수 없다.
