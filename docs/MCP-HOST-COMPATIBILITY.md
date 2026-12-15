# OMS 플러그인과 MCP UI의 공식 host 지원

확인일: **2026-11-24 (KST)**. 이 문서는 공식 지원 경로와 OMS의 구현 계획을 구분한다.
사용자의 실제 앱·계정에서 설치하거나 live rendering을 시험한 결과가 아니다.
상위 결정과 작업 순서는 [공통 제어 화면 로드맵](CONTROL-SURFACE-ROADMAP.md),
진행 추적은 [#438](https://github.com/eightmm/oh-my-setting/issues/438)을 따른다.
8절의 **2026-11-29 소스·fixture 점검**과 10절의 **2026-12-01 refresh 실증 계획**은
별도 범위이며, 위 확인일과 host matrix의 live 검증 상태를 갱신한 기록이 아니다.

## 1. 공통으로 공유하는 부분

| 계층 | 담당하는 일 | 지원만으로 보장되지 않는 것 |
|---|---|---|
| MCP | OMS 도구 호출, resource 조회, structured/text 결과 전달 | HTML 화면이나 특정 위치 |
| MCP Apps | `ui://` HTML resource, iframe, host와 view 사이 표준 bridge | 모든 앱의 side panel·메뉴·설정 지원 |
| Host extension | 대화 옆 탭, global 진입점, file viewer 등 host의 화면 배치 | 다른 host에서 같은 metadata 동작 |
| Native UI adapter | Claude Code Mods처럼 host 고유 element로 화면 구성 | 같은 HTML bundle의 직접 재사용 |

[MCP Apps 표준 개요][mcp-apps]에 따라 tool의 `_meta.ui.resourceUri`가
`text/html;profile=mcp-app` resource를 가리킨다. Host가 HTML을 읽어 iframe을 만들고,
view가 `ui/initialize`로 연결한 뒤 tool input/result를 받는다. UI의 `tools/call`은
host를 거쳐 server에 전달된다. 버튼마다 새 모델 turn이 필요한 것은 아니다.
UI가 없는 client를 위해 읽을 수 있는 `content`와 `structuredContent`를 함께 유지한다.

OMS 설계에서는 이 경로 모두 같은 runtime projection과 typed action owner를 사용한다.
UI host, Main harness, inference provider, account와 물리적 실행 host를 분리한다.
어느 앱에서 화면을 여는지는 Main 선택이나 실행 소유권 변경을 뜻하지 않는다.

## 2. 공식 지원 matrix

| Host surface | 공식 UI 경로 | 대화 옆 화면과 조건 | OMS live 검증 |
|---|---|---|---|
| ChatGPT desktop 안의 Codex | MCP Apps + OpenAI extensions | `thread` content tab 지원; 실제 배치는 host 결정 | 미실시 |
| ChatGPT Work web | MCP Apps + OpenAI extensions | 공식 spec의 Web 지원 표 적용; classic ChatGPT web와 구분 | 미실시 |
| Codex CLI | MCP tools·plugin browser | 이 문서에서 HTML side panel renderer 지원을 확인하지 못함 | 미실시 |
| Codex IDE extension | 직접 MCP 연결과 plugin 설치를 구분 | 공식 문서는 plugin 미지원; desktop UI 지원을 전이하지 않음 | 미실시 |
| Claude Chat web/Desktop | MCP Apps HTML | `fullscreen` 요청이 side panel 또는 전체 화면으로 표현; rollout 조건 있음 | 미실시 |
| Claude Code CLI/Desktop Code/VS Code | MCP 결과는 text; native Mods UI 별도 | 지원 버전의 Mod pane; iframe renderer와 다른 구현 | 미실시 |
| Antigravity App | MCP Apps + AGY extensions | v2.34.0+의 `aux_pane`, `global`, `file` | 미실시 |
| Antigravity CLI/IDE | MCP tools | `ui://` iframe 미지원, text fallback | 미실시 |

Matrix의 근거는 아래 host별 공식 문서다. 표의 미실시는 platform 미지원 판정이 아니다.
실제 설치 대상의 버전·계정·조직 정책과 capability를 읽어 feature별로 확인한다.

## 3. ChatGPT desktop / Codex

[제품 변경 기록][openai-changelog]은 2026-07-09 Codex 앱이 macOS/Windows의
ChatGPT desktop 앱에 통합됐다고 설명한다. [Plugin 안내][openai-plugins]는 desktop
Codex의 plugin 사용과 CLI의 plugin browser를 지원하고 IDE extension은 구분한다.

[OpenAI MCP Extensions spec][openai-spec]은 Desktop의 `thread`를 지원으로 표기한다.
사용자가 대화 안의 새 content tab으로 MCP App을 열 때 tool에 `{}`가 전달되고,
thread마다 별도 UI instance가 생긴다. 최소 metadata의 모양은 다음과 같다.

```json
{
  "_meta": {
    "ui": { "resourceUri": "ui://oms/dashboard" },
    "openai/ui": { "entrypoints": [{ "type": "thread" }] }
  }
}
```

이 resource 이름은 설계 예시이며 현재 구현된 OMS 도구를 뜻하지 않는다.
`global`은 전역 진입점, `file`은 지원 파일의 viewer 확장이다. `thread`를 물리적으로
항상 오른쪽인 고정 좌표로 해석하지 않는다. Spec의 Web 열은 **Work browser**이며
classic ChatGPT를 제외한다. 구버전 standalone Codex에도 자동 적용된다고 가정하지 않는다.

OMS는 지원 surface 안에서 UI를 제공한다. Host 앱 전체 DOM/CSS 변경이나 다른 대화의
기록 추출을 이 entrypoint 계약에 포함하지 않는다. [개발자 확장 안내][openai-extensions]와
지원 matrix를 착수 시 재확인하며 최소 버전을 근거 없이 만들지 않는다.

## 4. Claude: Chat/Desktop과 Code를 별도 adapter로 취급

### Chat web / Desktop의 HTML

[MCP Apps quickstart][claude-quickstart]는 Claude의 HTML rendering과 Claude Code의
text-only tool 소비를 구분한다. Remote connector URL은 Anthropic infrastructure에서
접속하므로 그 경로에서 사용자의 `localhost`에 접근할 수 없다. Desktop 설정 파일을
통한 local MCP 연결은 별도 경로다. 첫 로컬 실증에 원격 hosting이 필수는 아니다.

[Display modes][claude-display]에 따라 view는 `inline`과 `fullscreen`을 선언하고,
사용자 click/key 동작에서 `app.requestDisplayMode({ mode: "fullscreen" })`를 요청한다.
Claude는 side panel과 전체 화면을 모두 `fullscreen`으로 보고한다. 실제 크기는
`hostContext.containerDimensions`로 읽는다. `sidebar`라는 SDK mode를 만들지 않는다.

Side panel은 일부 조직과 대화에 제공된다. 반환 mode와 사용 가능한 mode를 확인해
fallback하며, 지원 계정 전체에 항상 열린다고 표시하지 않는다. 자동 확장 선호는
resource의 `_meta.ui.preferredDisplayMode`로 요청할 수 있지만 **Claude 확장**이다.
이 필드의 위치와 표준화 상태는 착수 시 재확인한다.

[Global entrypoint][claude-entrypoints]는 `openai/ui`의 `global` metadata를 받아
Artifacts에서 앱을 열고 sidebar에 고정하는 경로다. 제한된 조직의 unified experience와
remote custom/Verified connector 조건이 있으며 Community listing은 제외된다.
이는 OpenAI의 모든 extension 또는 `window.openai` API 호환성의 증거가 아니다.

### Claude Code의 native Mods

[Mods overview][claude-mods]와 [UI API][claude-mod-ui]는 JS/TS event handler가 native
element를 그리는 경로를 제공한다. `$.ui.open({ id, title })`로 pane을 열고 `ui.render`의
`Pane` handler에서 내용을 반환한다. 넓은 fullscreen terminal에서는 transcript 옆,
그 외에는 prompt 위에 배치된다. MCP의 HTML resource를 그대로 terminal에 띄우는 기능은 아니다.

| 실행 surface | 문서의 버전·제약 |
|---|---|
| Terminal | Claude Code 2.1.287+ |
| Desktop Code tab | 내장 Claude Code 2.1.286+; 앱 버전과 구분 |
| VS Code | extension 2.1.299+; feature flags를 받지 않는 환경은 2.1.304+ |
| `claude -p` / Agent SDK | handler 실행과 UI rendering을 구분; UI는 렌더링하지 않음 |
| WSL/SSH/cloud | 설치 위치와 session 종류별 제한; local 성공을 전이하지 않음 |

OMS Mod는 선택형 projection renderer로 계획한다. Mod가 사용자 권한으로 실행되는
native code라는 사실은 OMS의 lease·approval·typed writer 검사를 생략할 근거가 아니다.
공통 데이터 계약은 공유하되 HTML과 native element renderer를 억지로 하나로 합치지 않는다.

## 5. Antigravity

[AGY MCP Apps][agy-apps]는 App v2.34.0+와
`capabilities.extensions["io.modelcontextprotocol/ui"]`를 명시한다. Side panel metadata는
다음 형태다. 이 역시 OMS의 구현 완료 예제가 아니다.

```json
{
  "_meta": {
    "ui": { "resourceUri": "ui://oms/dashboard" },
    "com.google.antigravity/ui": {
      "entrypoints": [{ "type": "aux_pane", "title": "OMS" }]
    }
  }
}
```

`aux_pane`은 tool 완료나 메뉴로 열리고 `(server, tool)`별 탭 하나를 갱신한다.
수동 launch는 `{}`다. `global`은 대화 밖 full-page이고 conversation-only capability가
없다. `file`은 opaque file reference를 받는다. `aux_pane`/`global` tool은 inline 대신
그 surface에 표시된다. CLI/IDE는 iframe을 렌더링하지 않는다.

CLI는 `_meta.ui.visibility`를 무시할 수 있다. 따라서 app-only helper도 server에서
caller·scope를 검사해야 한다. View의 tool 호출은 owning server에 한정되고 닫을 때
진행 중 호출이 중단된다. Teardown 알림과 persistent browser storage에 의존하지 않는다.
OMS 실행 수명과 기록은 backend에 두고 재접속 시 같은 run을 조회한다.

## 6. 현재 OMS 구현과 adapter 경계

[MCP server](../crates/oms-mcp-server/src/lib.rs)와
[panel resource owner](../crates/oms-mcp-server/src/panel.rs)는 다음 resource를 제공한다.
새 discovery와 tool metadata는 아래 현재 resource를 가리킨다. 이전 URI는 현재 HTML을
읽는 호환 alias로 유지하며, 별도의 오래된 renderer나 추가 권한을 뜻하지 않는다.

| UI | 현재 resource | `resources/read` 호환 alias |
|---|---|---|
| Home | `ui://oms/home/v2.html` | `ui://oms/home/v1.html` |
| Project Graph | `ui://oms/project-graph/v2.html` | `ui://oms/project-graph/v1.html` |
| Conversation | `ui://oms/conversation-panel/v52.html` | v1–v51의 기존 conversation URI |

[Home HTML](../crates/oms-mcp-server/src/home-panel.html)과
[Graph HTML](../crates/oms-mcp-server/src/project-graph.html)은 이제
[MCP Apps 2026-01-26][mcp-apps-stable]의 `ui/initialize`/initialized handshake,
tool-result와 host-context 알림, 크기 변경 알림, teardown을 처리한다. Graph는 표준
`ui/message` 전송과 기존 OpenAI adapter를 지원한다. 표준 전송이 실패하면 초안을
남기고 실패를 표시하며, `isError: true` 결과를 전송 성공으로 표시하거나 legacy
adapter로 다시 보내지 않는다. 화면을 그리는 동작만으로 메시지를 보내지 않는다.

표준 bridge에서 Home은 지원하는 protocol version과 올바른 `hostCapabilities` object로
handshake를 완료한 뒤에만 host 결과를 받는다. `serverTools` capability가 없으면 host가 전달한
카드는 표시하되 새로고침을 비활성화하고 polling·warmup 조회를 시작하지 않는다.
잘못되거나 지원하지 않는 handshake에는 initialized 알림이나 tool 호출을 보내지 않는다.

[Conversation HTML](../crates/oms-mcp-server/src/conversation-panel.html)은 초기화 응답을
받고 initialized 알림을 보낸 뒤 `<main>`의 실제 크기를 보고한다. `ResizeObserver`의
연속 변경은 한 번의 측정으로 모으고 같은 크기는 다시 보내지 않는다. Viewport 높이를
내용 높이로 사용하지 않아 내용 축소도 반영한다. Observer가 없으면 DOM 변경과 window
resize로 측정하며, 두 observer 모두 없으면 최초 측정과 window resize만 사용한다.
Host teardown과 `pagehide`는 observer·예약 측정을 해제하고 늦은 초기화 응답도 차단한다.
이 알림은 focus를 이동하지 않는다. Top-layer dialog의 실제 배치·reflow는 host 검증 대상이다.

DOM 렌더링, 사용자 입력과 `postMessage` bridge는 browser JavaScript의 책임이다.
프로젝트 데이터 읽기, 실행 상태와 권한 결정은 기존 Rust owner에 남는다.
[기여 가이드의 언어 경계](../CONTRIBUTING.md#rust-workspace)를 따른다.
이 구현과 fixture 결과는 Claude/AGY live rendering이나 host 간 control parity의
증거가 아니다. 실제 host의 화면 배치와 capability는 별도 확인한다.

| 기존 경로 | 재사용 및 변경 경계 |
|---|---|
| [Claude marketplace](../.claude-plugin/marketplace.json) | `oms-skills`와 `oms-panel`을 따로 선택할 수 있다. 네이티브 pane은 설치된 `oms`를 호출하며 현재 프로젝트에서 `/oms-panel`로 연다 |
| [MCP integration writer](../crates/oms-command-lifecycle/src/integrations.rs) | Claude local stdio 등 기존 설정·소유권 재사용 |
| [AGY bundle](../plugins/antigravity/plugin.json)와 [installer](../crates/oms-command-lifecycle/src/plugins.rs) | 기존 `mcp_config.json` 생성과 설치·제거 ownership 재사용 |
| Runtime·panel-core·session adapters | 같은 projection, Main binding, generation과 기존 action writer 유지 |

[Claude의 component matrix][claude-plugin-support]는 Chat/Cowork/Code가 같은 folder의
서로 다른 subset을 읽는다고 명시한다. Chat에서 plugin-bundled local MCP가 무시되는 것과
Desktop 개발 설정의 local server 연결은 다른 경로다. Local CLI용 skill은 remote Chat의
typed MCP 도구 안내로 조정하며 임의 shell proxy를 추가하지 않는다.
[AGY packaging][agy-plugins]의 manifest와 `mcp_config.json`도 별도 adapter로 유지한다.

## 7. 구현·검증 순서와 canonical Issue

1. **#432/#433:** 기존 runtime의 bounded 읽기 projection과 text 결과를 공통 계약으로 확정한다.
2. **#438:** 표준 bridge를 바탕으로 OpenAI `thread`, Claude display modes,
   AGY `aux_pane`을 각각 capability 확인 뒤 사용한다. Claude Code Mod는 독립 선택 slice다.
3. **#441:** 설치·인증·연결·UI rendering·관측·제어 상태를 나눠 표시한다.
   Local Claude Desktop/AGY App의 read-only 실증은 #435의 remote ChatGPT pilot과 병행 가능하다.
4. **#434/#435:** remote caller/repo/Room binding 검증 후 private ChatGPT 연결을 실증한다.
   로컬 pilot도 자신의 caller·scope 경계를 검증하며 remote 권한을 자동 상속하지 않는다.
5. **#443:** 빈 인자 launch, 새 conversation, link와 context reference로 같은 run을 다시 연다.
   UI 복원·conversation 전송을 Main 재시작이나 native message delivery로 계산하지 않는다.
6. **#445:** host별 bundle·버전·연결 경로와 private/public 배포·rollback 증거를 남긴다.
   실제 control은 별도 #436/#437 계약과 검증을 통과한 기능만 노출한다.

최소 검증 표의 key는 `host / surface / version / account-policy / transport / feature`다.
각 행에는 `supported`, `partial`, `unsupported`, `unknown`, fallback과 함께
**공식 문서 근거 / fixture 결과 / live 결과**를 분리해 기록한다. 문서 지원을 live 성공으로
승격하거나 한 host의 성공으로 전체 matrix를 채우지 않는다.

Read-only pilot은 동일 repo/run/revision 확인, `{}` 초기 화면, 없는 capability의 fallback,
stale/gap/오류 표시, view 종료·재접속, 중복 Main 방지와 권한 없는 호출 거절을 검증한다.
기존 owner의 가장 가까운 fixture를 확장하고 실제 설치 대상에서의 rendering은 별도 증거로
남긴다. 이 문서 등록은 plugin 설치·원격 endpoint 개방·유료 실행의 완료 기록이 아니다.

## 8. 2026-11-29 소스와 fixture 점검

이번 점검은 native stdio MCP server의 요청·응답 경계와 Home/Graph bridge,
Conversation 크기 알림과 종료 수명주기에 한정한다.
공식 규격, 구현과 가까운 회귀 fixture를 대조했으며, 전체 MCP 적합성 인증이나
워크스페이스의 모든 소스에 대한 전수 감사를 뜻하지 않는다. 2절의 실제 host 검증은
여전히 미실시다.

### Protocol 경계

[JSON-RPC 2.0][jsonrpc]과 [RFC 8259][json-rfc]를 기본 wire 기준으로,
[MCP 2026-07-28 기본 규격][mcp-basic-modern]과 [버전 호환 규칙][mcp-versioning]을
modern 요청의 기준으로 사용한다. Batch는 당시 수신 지원을 요구한
[MCP 2025-03-26 규격][mcp-batch-2025]에 맞춰 별도 처리한다.

| 경계 | 현재 구현과 제한 |
|---|---|
| stdio 입력 | UTF-8 strict JSON을 읽는다. newline으로 구분한 레코드는 최대 256 KiB, JSON container 깊이는 최대 1024다. 이 수치는 OMS의 자원 제한이다 |
| JSON-RPC envelope와 ID | `jsonrpc: "2.0"`, 문자열 method와 object params를 검사한다. 요청 ID는 문자열 또는 수학적 정수이며 `null`은 거부한다. 숫자의 원래 표기를 보존하고 정수 판정에 부동소수점 반올림을 사용하지 않는다. ID 없는 유효 notification은 응답하지 않고 tool도 실행하지 않는다 |
| Modern 요청 | 각 요청의 `params._meta`에 `io.modelcontextprotocol/protocolVersion`과 `io.modelcontextprotocol/clientCapabilities`가 필요하다. 누락·잘못된 형태는 `-32602`, 미지원 revision은 `-32022`다. `server/discover`는 stateless이며 modern `initialize`와 `ping`은 `-32601`로 거부한다 |
| Legacy 초기화 | `initialize`는 legacy revision만 협상한다. 초기화가 modern metadata를 생략할 권한을 주지 않으며, modern 요청은 매번 자기 metadata로 처리한다 |
| Legacy batch | `2025-03-26`으로 초기화한 뒤에만 1–16개 member를 받는다. 빈 배열·초과 batch와 다른 era의 batch는 거부한다. `initialize`나 다른 revision이 섞인 frame은 member 실행 전에 전체 거부한다 |
| 요청별 취소 | stdio 연결에서 `notifications/cancelled`의 활성 요청 ID를 찾아 대기 중 실행을 생략하고 진행 중 요청의 후속 응답을 억제한다. 취소된 batch member를 제외한 결과는 유지한다. 이미 진입한 native 동작을 강제 종료하거나 반영된 변경을 되돌리지는 않는다 |
| 내부 artifact parser | 기존 Python 호환 숫자·문자열 처리와 깊이 9997 계약은 유지한다. 이 내부 parser의 허용 범위를 MCP wire로 확장하지 않는다 |
| 출력 JSON | 내부 artifact에서 온 `NaN`/`Infinity`를 wire에 쓰지 않는다. 해당 응답은 유효한 요청 ID를 보존한 `-32603` 오류로 바꾸며, 같은 batch의 정상 응답은 유지한다 |

구현 근거는 [protocol validator](../crates/oms-mcp-server/src/protocol.rs),
[요청별 취소 registry](../crates/oms-mcp-server/src/cancellation.rs),
[wire와 artifact parser](../crates/oms-mcp-server/src/value.rs),
[stdio framing과 응답 writer](../crates/oms-mcp-server/src/lib.rs)다.
여기서 modern `ping` 거부는 server 연결의 MCP revision 규칙이며, 별도 Apps iframe
bridge의 handshake나 메시지 계약을 없애는 뜻이 아니다. 이번 대상은 stdio server다.
Streamable HTTP와 그 OAuth server 경로의 구현·적합성은 이 점검에 포함하지 않는다.

### 취소 경계와 남은 범위

[일반 cancellation 규칙][mcp-cancellation-modern]과 [stdio 규칙][mcp-stdio-modern]에
맞춰 production `Server::serve_connection`은 Core, Full, Panel, MCP App profile 모두에서
요청 실행과 입력 읽기를 분리한다. 유효한 취소 notification은 응답 writer와 같은 lock
아래 활성 요청에 적용되므로 취소 처리 후 해당 응답이 새로 쓰이지 않는다. 문자열 ID와
숫자 ID는 구분하며, 숫자는 부동소수점 반올림 없이 같은 수학적 값을 대응한다.
잘못된 notification, 알 수 없거나 완료된 ID는 무시하고 `initialize`는 취소하지 않는다.
이미 전송된 응답은 회수할 수 없으며, 이 경쟁 상황에서 별도 취소 응답을 만들지 않는다.
기존 panel의 실행 worker 하나와 별도 대기 frame 최대 8개 제한을 모든 profile에 적용한다.
Queue가 가득 차면 실행하지 않고 기존 `-32000` busy 오류를 반환한다. 활성 ID를 중복 사용한 요청은
실행 전에 `-32600`으로 거부하며 완료·거절한 요청은 registry에서 제거한다.

Core와 Full의 `oms_peer_result`에서 `ids`로 여러 건을 조회하면 입력순으로 종료된 한 건을
돌려준다. 다음 호출에는 `remaining_ids`를 사용한다. 이 목록에는 아직 반환하지 않은 완료 건과
실행 중인 건이 모두 들어간다. `pending_ids`에는 실행 중인 건만 들어간다. 두 목록 모두
첫 등장 순서를 유지하고 중복 ID를 제거한다. 다른 세션의 작업이 섞이면 전체 조회를 거절한다.

단일·다중 결과를 기다리는 동안 같은 worker가 `tasks/cancel` 등 다른 요청을 처리한다.
대기 중인 조회는 기존 수용 한도에 포함되고 최초 마감 시각을 유지한다. EOF나 연결 인계 시에는
마지막 상태를 반환한다. `notifications/cancelled`는 해당 RPC의 대기와 응답만 중단한다.
큐에서 대기하던 요청은 꺼낼 때 취소 여부를 확인한다. 실제 작업의 취소는 소유권과 상태를
검사하는 `tasks/cancel`을 사용하고 `tasks/get`으로 접수와 종료를 구분한다.
이미 시작한 다른 native 동작은 안전하게 끝낸다. 공개 동기 API인
`handle`/`serve`/`serve_with_services`는 기존 대기 방식을 유지한다.

[MCP Apps 규격][mcp-apps-stable]의 `ui/notifications/size-changed`는 Home/Graph와
Conversation에 구현했다. 실제 host browser 설치·렌더링, 보조공학 사용, 시각적 대비와
macOS 동작은 이번 점검에서 재검증하지 않았다. 로컬 DOM·bridge fixture 결과를 WCAG
인증이나 전체 host 지원 판정으로 전환하지 않는다. 구체적인 후속 완료 기준은 9절에 둔다.

회귀 근거는 [native MCP suite](../crates/oms-mcp-server/tests/native.rs)의 discovery,
transport bounds, canonical protocol, parser reference, legacy batch와 request cancellation 사례,
[Home fixture](../crates/oms-mcp-server/tests/home-panel.test.mjs)의 handshake·passive mode,
[Conversation fixture](../crates/oms-mcp-server/tests/conversation-panel.test.mjs)의 크기 변화·종료,
[Graph fixture](../crates/oms-command-graph/tests/offline_graph.cjs)의 `bridgeCases()`다.
전체 `./verify`와 CI 상태는 해당 변경의 실행 결과로 별도 확인한다.

## 9. 후속 구현과 실증 완료 기준

Host·접근성 실증은 [#438](https://github.com/eightmm/oh-my-setting/issues/438),
설치·버전·배포와 rollback 증거는 [#445](https://github.com/eightmm/oh-my-setting/issues/445)에
연결한다. 아래는 실행 계획이며 아직 수행하지 않은 행의 상태는 **NOT_RUN**이다.
이 표를 채우려고 실제 계정 설정·운영 설치·원격 endpoint를 자동 변경하지 않는다.

### 협력적 취소 구현

| 순서 | 구현 위치와 방법 | 완료 기준 |
|---|---|---|
| 1 | Rust MCP 실행 경계의 요청별 cancel token을 native owner에 명시적으로 전달한다. 전역 중단 flag나 process-group kill로 치환하지 않는다 | 한 요청 취소가 다른 요청·Main·Lead 실행을 중단하지 않음; 완료 ID와 재사용된 ID 사이에 token이 섞이지 않음 |
| 2 | 읽기 전용 장기 작업부터 chunk·외부 조회 경계에서 token을 확인하고 요청이 독점 소유한 자원을 해제한다 | 다음 명시된 checkpoint까지 중단하며 응답·progress가 재개되지 않음; 다른 요청은 계속 처리; checkpoint 없는 blocking 호출은 제한을 명시 |
| 3 | 변경 작업은 기존 writer의 권한 검사·원자적 commit과 receipt 경계를 기준으로 연결한다. commit 전에는 중단하고 commit 후에는 receipt를 보존한다 | 취소가 권한 검사를 건너뛰지 않음; 부분 기록·중복 실행 없음; 응답이 없어도 기존 status 조회로 최종 결과 확인 가능 |
| 4 | 동기 embedding API는 별도 opt-in 취소 context가 필요한지 caller와 검토한다 | 기존 동기 caller의 실행·오류 계약 유지; stdio의 취소 지원을 embedding 전체 지원으로 표시하지 않음 |

가까운 회귀 위치는 [stdio native tests](../crates/oms-mcp-server/tests/native.rs)와
해당 native operation owner의 fixture다. Pause barrier를 둔 실행으로 대기 중·진행 중·
commit 직전·직후 취소를 각각 재현한다. 실제 외부 서비스나 사용자의 작업을 중단하는
테스트로 대체하지 않는다. 새 checkpoint마다 자원 해제와 재시도 시 receipt 보존을 확인한다.

### 실제 host 실증

| 대상 | 필수 확인 | 현재 live 상태 |
|---|---|---|
| ChatGPT desktop / Codex의 MCP Apps surface | `{}`로 Home 열기, project 전환, Conversation·Graph 열기, 재접속 시 같은 run 확인 | NOT_RUN |
| Claude Chat/Desktop의 지원 연결 경로 | 실제 제공 mode·capability, inline/fullscreen 전환, 미지원 기능의 fallback | NOT_RUN |
| Antigravity App의 지원 surface | `aux_pane` 재열기, 기존 run 유지, view 종료 후 요청·알림 중단 | NOT_RUN |
| HTML renderer 없는 CLI surface | text/structured 결과, resource 미표시와 도구 실패를 구분 | NOT_RUN |

각 surface에서 Home·Conversation·Graph를 따로 확인한다. 도구 호출 capability가 없는
경우의 Home passive 상태, host message 거절 시 초안 유지·중복 미전송, 내용의 성장과
축소, dialog 열기·닫기, teardown 직전 진행 중 읽기, 재열기 후 중복 Main 없음이 필수다.
호스트가 UI 기능을 제공하지 않는 경우 renderer 성공으로 기록하지 않고 확인된 fallback을
별도 결과로 남긴다. 실제 변경 동작은 격리된 fixture 프로젝트에서 권한이 확인된 경우만 쓴다.

### 접근성과 macOS

[#438](https://github.com/eightmm/oh-my-setting/issues/438)의 실제 host별 확인 항목:

- [Keyboard][wcag-keyboard]와 [Focus Visible][wcag-focus]: Tab·Shift+Tab·Enter·Space·Escape로
  project 선택, dialog, 새로고침을 조작한다. focus trap이 없고 dialog 종료 후 opener로 복귀하며,
  resize·background refresh가 입력 focus를 빼앗지 않아야 한다.
- [Reflow][wcag-reflow]: 320 CSS px 폭 또는 1280 px viewport의 400% 확대에서 control·문장이
  잘리거나 불필요한 양방향 스크롤이 생기지 않아야 한다. 2차원 Graph canvas의 예외를
  주변 버튼·설명·목록 전체에 적용하지 않는다. 실제 host fullscreen과 inline에서 확인한다.
- [Status Messages][wcag-status]와 [Name, Role, Value][wcag-name-role]: host OS의 보조공학으로
  로딩·실패·완료와 disabled/expanded 상태를 확인한다. focus 이동 없이 필요한 상태가 전달되고,
  단순 크기 알림이나 polling마다 같은 안내가 반복되지 않아야 한다.
- [Contrast Minimum][wcag-contrast]: 실제 host의 light/dark/theme token 조합에서 일반 텍스트
  4.5:1, 큰 텍스트 3:1 기준과 해당 예외를 확인한다. 측정한 색·상태·대비를 증거로 남긴다.

[#445](https://github.com/eightmm/oh-my-setting/issues/445)의 macOS 실증은 기존 Bash 5+와
고정 Rust toolchain이 있는 격리 checkout에서 **동일 commit SHA**를 사용한다.
`bash scripts/check.sh --preflight`, `bash ./verify`,
`bash tests/install-lifecycle-smoke.sh`의 결과와 OS/architecture를 기록한다.
설치 lifecycle fixture가 만드는 임시 환경의 결과를 사용자의 실제 설치 성공으로 표시하지 않는다.
macOS host UI 결과도 별도 행으로 기록하며 Linux CI 성공을 그대로 복사하지 않는다.

### 회귀 실행과 증거 형식

변경 영역에 맞는 가까운 검사를 선택한다. 전체 검증은 마지막 통합 tree에서 한 번 수행한다.

```bash
cargo +1.99.1 test --locked -p oms-mcp-server --lib
cargo +1.99.1 test --locked -p oms-mcp-server --test native
cargo +1.99.1 test --locked -p oms-mcp-server --test native -- --case request_cancellation
cargo +1.99.1 test --locked -p oms-mcp-server --test native -- --case handoff_protocols
node --test crates/oms-mcp-server/tests/conversation-panel.test.mjs crates/oms-mcp-server/tests/home-panel.test.mjs
node crates/oms-command-graph/tests/offline_graph.cjs
```

`native`는 `harness = false`로 자체 실행기를 쓴다. 실행기 인자 없이 `--test native`로
전체 시나리오를 실행하고, `--test native -- --case NAME`으로 이름이 정확히 일치하는
시나리오 하나만 실행한다. 실행기는 이름이나 옵션을 인식할 수 없거나 인자가 부족하거나
남으면 오류로 종료한다. libtest의 위치 인자 필터, `--nocapture`, `--test-threads=...`도
거부한다. Cargo의 종료 코드는 실행기의 종료 코드와 다를 수 있다.
라이브러리 테스트를 필터링할 때는 Cargo에 `--lib`를 지정해 libtest 인자가
`native` 실행기에 전달되지 않도록 한다.

각 live 기록에는 `host / surface / host version / OS + architecture / transport /
MCP revision / advertised capabilities / source commit SHA / installed build digest + source SHA /
app version / resource URI / observed date + timezone / case / PASS|FAIL|NOT_RUN / evidence`를 넣는다.
설치 build의 source SHA를 입증할 수 없으면 `UNKNOWN`으로 남긴다. 앱 version만으로 source
SHA를 추정하지 않는다. 증거는 민감한 내용이 없는 screenshot·재현 단계·fixture/CI 링크다.
실행하지 못한 경우 이유와 다음 실행 환경을 기록하고, source·fixture·live 결과를 분리한다.

## 10. 기존 대화의 update·handoff 실증 패킷

**상태: DESIGN / LIVE NOT_RUN.** 기준 소스는
`1d81f5f87b2501da502d3c66c807fdd6b2b8f17d` (2026-12-01)다. 이 절은
[#505](https://github.com/eightmm/oh-my-setting/issues/505)의 열린 검증 항목을
[#438](https://github.com/eightmm/oh-my-setting/issues/438)의 host matrix와
[#445](https://github.com/eightmm/oh-my-setting/issues/445)의 release 증거에 연결한다.
새 refresh daemon이나 별도 install 경로를 제안하지 않으며, 이 문서 변경은
설치·계정 연결·process signal·live UI 시험을 수행하지 않는다.

### 이미 구현된 범위와 남은 증거

| 항목 | 현재 근거 | 이 근거가 입증하지 않는 것 |
|---|---|---|
| 설치 후 stale server 처리 | [#748](https://github.com/eightmm/oh-my-setting/pull/748), [doctor의 `retire_stale_mcp_servers`](../crates/oms-command-lifecycle/src/doctor.rs): Linux의 이 install 소유 idle server만 검사. SIGUSR1 수신 capability를 pidfd 고정 뒤 다시 확인하며, older server의 TERM은 인식한 redial host에 한정 | 특정 live Codex 대화가 새 resource를 받았음; macOS의 자동 sweep |
| In-place handoff | [main의 `mcp_handoff`](../crates/oms/src/main.rs): owned install receipt와 payload 검사 후 같은 pid/stdio에서 새 build로 exec. 같은 build·invalid payload·exec 실패 시 기존 server 계속 실행 | Host의 resource cache나 이미 그린 iframe도 자동 교체됨 |
| Protocol 보존 | [server](../crates/oms-mcp-server/src/lib.rs)와 [native `handoff_protocols` fixture](../crates/oms-mcp-server/tests/native.rs): frame 경계, 이미 받은 작업 drain, legacy 협상 상태, tools/resources list-changed 알림 | 실제 host가 알림을 소비했음; modern 요청별 metadata 검사를 생략할 수 있음 |
| Apps·취소 경계 | [#750](https://github.com/eightmm/oh-my-setting/pull/750), 8–9절의 owner와 fixtures | 실행 중 native 동작의 즉시 중단, 실제 host rendering·접근성 통과 |
| 과거 live 관측 | [#505 기록](https://github.com/eightmm/oh-my-setting/issues/505): 이전 versioned update의 대화 resource 회복과 동일 version의 stale 사례가 모두 있음 | 현재 build의 handoff 성공이나 모든 host의 일관된 refresh |

현재 source의 동작과 fixture가 존재한다는 사실을 기록한 표다. 이 Draft에서 Rust
fixture를 새로 통과시킨 기록이 아니다. #748 이후 두 build 사이의 **원래 대화** 검증은
아래 절차로 새로 수행해야 한다.

### 같은 업데이트를 세 관측 경로에서 비교한다

격리한 install과 fixture 프로젝트에서, handoff가 들어 있는 old/new 두 build를
준비한다. 실제 host·설치 변경 권한과 대상이 정해진 시점에 실행한다. 두 build의
동일-SHA gate와 install proof는 기존 landing/lifecycle 경로를 따른다.

| 경로 | 수집 대상 | 목적 |
|---|---|---|
| A: 업데이트 전부터 열어 둔 원래 대화 | 해당 conversation에 실제로 전달된 `resources/list`, `resources/read`, project graph, panel snapshot | #505의 핵심 판정 대상. 새 대화의 성공을 A의 결과로 대신 쓰지 않음 |
| B: 같은 host의 host-wide discovery | Host가 공표한 tool/resource와 resource digest | Announced 상태와 A가 실제 사용하는 connection을 구분 |
| C: 설치된 build에서 새로 시작한 disposable MCP process | Source/build identity, 같은 resource bytes, 같은 fixture repo의 graph/snapshot | 설치 결과의 비교 기준. 이 process만 성공한 경우 A의 refresh는 미확인 |

실행 순서는 다음과 같다.

1. Old build에서 A의 resource URI·SHA-256과 graph mode/revision, repo/Room/run,
   Main binding 및 기존 Lead 결과의 읽기 가능 여부를 기록한다. 별도 대화를 control로
   두고 그 대화의 Main/run도 비교할 수 있게 한다. 기록에는 raw transcript를 넣지 않는다.
2. 기존 update 경로로 new build를 설치하고 native install receipt와 sweep 결과를
   보존한다. `signalled` 또는 `ended` 개수는 전달 결과이며 handoff 성공 판정이 아니다.
   Signal을 반복하거나 전체 MCP process를 kill하는 재시도는 하지 않는다.
3. A의 다음 정상 사용자 turn에서 **conversation-scoped** 요청을 보낸다. Host-wide
   요청만 가능한 환경이면 A는 NOT_RUN으로 남긴다. Goal continuation이나 새 대화만
   시험했다면 그 경로를 별도 기록하고 정상 사용자 turn 증거와 구분한다.
4. A/B/C의 실제 bytes digest와 source/build identity를 비교한다. URI가 같거나
   version 문자열만 바뀐 것으로 성공 판정하지 않는다. Graph는 같은 fixture repo의
   기대 mode/revision과 대조하며, update 자체가 index revision 변경을 보장한다고
   가정하지 않는다. Alias URI도 현재 resource와 일관되게 읽혀야 한다.
5. A의 Main/run/Lead 결과가 보존되고 update·reopen으로 duplicate attempt가 생기지
   않았는지 확인한다. Control 대화도 기존 작업이 유지되고 호출이 계속 성공해야 한다.
   Sweep가 다른 idle server를 적법하게 handoff한 사실과 작업 중단을 구분한다.
6. HTML surface가 있는 경우에만 이미 열린 view, 닫고 다시 연 view의 rendering을
   각각 확인한다. Resource fetch PASS와 iframe rendering PASS는 별도 결과다.
   내용 성장·축소와 focus·teardown 확인은 9절의 기존 case를 재사용한다.

### 실패·복구 matrix

| 조건 | 기대 동작 및 기록 | 완료 판단 |
|---|---|---|
| Handoff 지원 old → 지원 new, idle Linux server | 같은 pid/stdio의 새 native build, protocol 유지와 list 알림. A/B/C 비교 | A의 새 bytes·graph·binding·Lead 읽기까지 확인해야 PASS |
| Busy 또는 partial input | Accepted work를 잃지 않음; sweep는 busy server를 남길 수 있음. Native fixture로 frame/drain 경계 재현 | 아직 old build이면 PENDING; 무조건 실패나 refresh 성공으로 보고하지 않음 |
| Old server에 handoff capability 없음 | 인식한 host별 TERM-or-leave 경로와 doctor 안내. Codex의 reconnect를 추측하지 않음 | 실제 supported recovery 후 A를 다시 측정; 해당 row에 host/version을 기록 |
| Owned receipt 없음, payload invalid, exec 실패 | 기존 server가 계속 요청을 처리하며 skip 이유를 남김 | 설치 성공/refresh 실패를 분리. 반복 update나 새 Main 생성으로 감추지 않음 |
| Handoff 없는 build로 rollback | Target의 실제 protocol·resource 계약과 TERM-or-leave 제한 재확인 | Rollback install, 대화 연결, resource, Main continuity를 각각 판정 |
| macOS 또는 다른 unprobed host | 자동 Linux sweep 성공을 전이하지 않음. 해당 host의 지원 reconnect 경로 확인 | 실행 전까지 NOT_RUN; 문서 지원만으로 PASS 채우지 않음 |

AGY의 과거 TERM 관측은
[어느 server가 종료됐는지 특정하지 못했다는 정정](https://github.com/eightmm/oh-my-setting/issues/505#issuecomment-7255511737)을
포함해 읽는다. 새 실증은 server identity·profile·host parent를 연결해 기록해야 하며,
“새 process가 생겼다”만으로 종료한 server의 호출이 복구됐다고 판정하지 않는다.

### PR·release에 남길 최소 증거와 종료 조건

9절의 공통 host key에 다음 필드를 추가한다. 새 runtime schema가 아니라 review용
evidence record이며, private process/session 식별자는 공개 가능한 별칭으로 치환한다.

| 필드 | 내용 |
|---|---|
| Input identity | Old/new source SHA, install/build digest, bundle version, host surface/version, transport, 실제 사용한 MCP revision |
| Observation path | A/B/C, 원래 conversation 또는 새 process 여부, 정상 turn/continuation, 관측 시각·timezone |
| Served identity | Resource URI와 SHA-256, graph mode/revision, host-announced identity와의 일치 여부 |
| Continuity | 같은 repo/Room/run/Main 여부, Lead 결과 읽기, duplicate attempt 유무, control 대화 결과 |
| Outcome | Install/connection/resource/rendering을 각각 PASS·FAIL·NOT_RUN·PENDING으로 기록; 실패 원인과 supported recovery의 별도 결과 |
| Evidence | Sanitized receipt·fixture/CI 링크·화면 증거. Credential, home path, raw provider transcript는 제외 |

#505는 최신 대상 host의 원래 대화에서 새 resource와 graph가 확인되고 Main/Lead
continuity 및 alias 호환이 보존됐을 때만 종료한다. #438은 그 host/surface 행의
rendering·fallback·접근성 증거가 추가로 필요하고, #445는 선택한 transport의
upgrade/rollback/remove 증거가 별도로 필요하다. 하나의 handoff PASS로 세 issue를
동시에 닫지 않는다. 공개 배포나 새로운 상주 서비스는 이 패킷의 범위가 아니다.

[mcp-apps]: https://apps.extensions.modelcontextprotocol.io/api/documents/overview.html
[mcp-apps-stable]: https://github.com/modelcontextprotocol/ext-apps/blob/main/specification/2026-01-26/apps.mdx
[mcp-basic-modern]: https://modelcontextprotocol.io/specification/2026-07-28/basic/index
[mcp-versioning]: https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning
[mcp-batch-2025]: https://modelcontextprotocol.io/specification/2025-03-26/basic
[mcp-stdio-modern]: https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio
[mcp-cancellation-modern]: https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation
[jsonrpc]: https://www.jsonrpc.org/specification
[json-rfc]: https://www.rfc-editor.org/rfc/rfc8259
[wcag-keyboard]: https://www.w3.org/WAI/WCAG22/Understanding/keyboard.html
[wcag-focus]: https://www.w3.org/WAI/WCAG22/Understanding/focus-visible.html
[wcag-reflow]: https://www.w3.org/WAI/WCAG22/Understanding/reflow.html
[wcag-status]: https://www.w3.org/WAI/WCAG22/Understanding/status-messages.html
[wcag-name-role]: https://www.w3.org/WAI/WCAG22/Understanding/name-role-value.html
[wcag-contrast]: https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html
[openai-changelog]: https://learn.chatgpt.com/docs/whats-new
[openai-plugins]: https://learn.chatgpt.com/docs/plugins
[openai-spec]: https://github.com/openai/mcp-extensions/blob/main/docs/spec.md
[openai-extensions]: https://developers.openai.com/plugins/build/extensions
[claude-quickstart]: https://claude.com/docs/connectors/building/mcp-apps/quickstart
[claude-display]: https://claude.com/docs/connectors/building/mcp-apps/display-modes
[claude-entrypoints]: https://claude.com/docs/connectors/building/mcp-apps/entry-points
[claude-mods]: https://code.claude.com/docs/en/plugins/mods/overview
[claude-mod-ui]: https://code.claude.com/docs/en/plugins/mods/interface
[claude-plugin-support]: https://claude.com/docs/plugins/platform-support
[agy-apps]: https://antigravity.google/docs/mcp-apps
[agy-plugins]: https://antigravity.google/docs/build-plugins
