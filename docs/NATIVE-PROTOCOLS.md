# 네이티브 협업의 프로토콜 경계

기준 커밋은 `a050de9cf`이다. [#958](https://github.com/eightmm/oh-my-setting/pull/958)의
checkout grant, [#959](https://github.com/eightmm/oh-my-setting/pull/959)의 Tasks와 ACP,
[#960](https://github.com/eightmm/oh-my-setting/pull/960)의 취소·기한 시험을 재사용했다.
세션과 예산의 기준은 [네이티브 협업](NATIVE-COLLABORATION.md)에 있다.

## N03과 N12 · 프레임 검증과 ACP

| 분류 | 기존 실행 경로 | 변경과 호환성 |
|---|---|---|
| CONSOLIDATE | [hook](../crates/oms-command-hooks/src/common.rs)의 엄격한 JSON 검사, [doctor](../crates/oms-command-lifecycle/src/mcp_probe.rs), [ACP](../crates/oms-command-peer/src/acp.rs), [알림](../crates/oms-command-hooks/src/notify.rs), [구독 broker](../crates/oms-command-providers-skills/src/broker.rs) | [oms-context의 codec](../crates/oms-context/src/rpc.rs)에서 크기와 중복 키를 검사하고 요청·알림·응답을 구분한다. ACP와 MCP는 JSON-RPC 2.0이 필요하다. Codex app-server의 버전 생략은 허용한다. |
| REMOVE | [lifecycle의 JSON 판독기](../crates/oms-command-lifecycle/src/runtime.rs)에서 이미 검증한 객체를 다시 순회 | 기존 [parse_json](../crates/oms-context/src/lib.rs)이 중첩 중복 키를 거부한다. 중복 순회와 도달할 수 없는 오류 분기를 삭제했다. |
| SIMPLIFY | 구독 broker의 정확한 모델 검색과 [카탈로그 갱신](../crates/oms-command-providers-skills/src/models.rs) | `model/list` 페이지 수 제한과 cursor 처리를 한 곳에 모았다. 최대 20페이지와 검색 조기 종료를 유지한다. |
| KEEP | 각 transport의 프로세스·소켓·인증, 읽기 제한, 시간제한, 세션 검증, 정리 | 공통 codec은 한 프레임만 처리한다. [기존 supervisor 연동](../crates/oms/src/services_acp.rs)이 계속 실행을 소유한다. |

[ACP v1 초기화](https://agentclientprotocol.com/protocol/v1/initialization)는 doctor와 실행기가 같은 요청 본문과 버전·capability 검사를 쓴다.
클라이언트의 파일·터미널 기능은 꺼져 있다. `oms doctor --acp-probe antigravity`와
`oms doctor --acp-probe gemini`는 초기화만 한다.
선택 옵션 `--session-check`는 [ACP 세션 규칙](https://agentclientprotocol.com/protocol/v1/session-setup)에 따라
닫기를 광고한 서버에서만 임시 세션을 만들고 닫는다. 재개도 광고하면 방금 만든 ID만 재개하고 다시 닫는다.
프롬프트를 보내지 않으며 모델 선택지의 존재로 모델 고정이나 쓰기 권한을 인정하지 않는다.
2026-12-15 Antigravity 1.5.31은 초기화에서 close와 resume을 광고했으나 네트워크를 차단한 빈 사용자 환경에서는
`session/new`가 `-32000`으로 거절돼 재개를 확인하지 못했다.
[Gemini CLI](https://geminicli.com/docs/cli/acp-mode/)의 `--acp`는 문서로 확인했다.
OMS의 ACP 실행 경로는 `OMS_PROVIDER_ACP=agy`로 선택한 읽기 전용 일회성 세션만 지원한다.

[Antigravity 문서](https://antigravity.google/docs/ide/extensions/acp/)에는 모델, 사고 수준, 모드와 세션 재개가 있다.
[configOptions](https://agentclientprotocol.com/protocol/v1/session-config-options)에 `mode`가 있으면
평면 또는 그룹 선택지에 현재 값과 `default`가 각각 한 번 있는지 확인한다.
전환이 필요하면 `session/set_config_option`을 보내고, 전체 설정 응답이 `default`를 확인한 뒤에만 프롬프트를 보낸다.
이전 `modes`만 보고한 경우 `session/set_mode`를 사용한다. 두 보고가 충돌하면 프롬프트를 보류한다.
실행 중 허용 모드를 벗어나거나 설정 갱신에서 기존 `mode`가 사라지면 [취소 절차](https://agentclientprotocol.com/protocol/v1/prompt-turn)를 시작한다.
모드 보고가 전혀 없으면 `unadvertised`로 남는다. 읽기 작업에서도 일회용 worktree 격리가 필요하다.

`configOptions: null`은 이전 모드 형식으로 처리한다. [세션 종료](https://agentclientprotocol.com/protocol/v1/session-setup)는
`sessionCapabilities.close`를 확인한 경우에만 요청한다. 같은 요청의 `-32002`도 이미 닫힌 세션으로 처리한다.
`usage_update`의 마지막 `used`와 `size`는 문맥 점유량이며 청구량으로 환산하지 않는다.
계정별 모델 선택, 실제 제공 모델, 호출별 사용량, 재개 신원은 이 실행기에서 검증하지 못했다.
모델 고정 grant는 ACP를 예약 전에 제외한다. 쓰기·effort·재개를 지원한다고 광고하지 않는다.
기존 native 실행으로 돌아가려면 해당 환경변수를 해제한다. 검증되지 않은 재호출은 하지 않는다.

## N10 · 같은 grant의 MCP Task

[MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28)과
[Tasks 확장](https://modelcontextprotocol.io/extensions/tasks/overview)의
[SEP-2663](https://github.com/modelcontextprotocol/ext-tasks/blob/main/seps/2663-tasks-extension.md)을 기준으로 한다.
서버의 `OMS_MCP_TASKS_EXTENSION=1`과 각 요청의 `io.modelcontextprotocol/tasks` capability가 모두 필요하다.
`ask`, `consult`, `advise`는 기존 operation ID에 쓰는 난수를 128비트로 늘렸다.
서버에서 확장을 켠 같은 checkout의 새 요청은 호스트 세션 주소의 해시를 기존 영수증에 보관한다.
잘못된 주소는 실행 전에 거절하고, 주소가 없으면 일반 도구 결과만 반환한다. 기존 8자리 난수 ID는 과거 checkout 범위를 유지한다.
기본 `ask`·`consult` 대화는 세션에 묶이면 operation ID를 쓰고 공용 `CURRENT`를 읽거나 바꾸지 않는다.
같은 대화를 재사용하려면 ID를 명시한다. 직접 지정한 공유 대화에는 여전히 다른 참여자가 접근할 수 있다.
목록은 최대 4,096개 항목에서 20개까지 표시한다. `scanIncomplete`가 참이면 `total`은 확인한 범위의 하한이다.
[Tasks 2026-07-28](https://tasks.extensions.modelcontextprotocol.io/specification/2026-07-28/tasks)에 맞춰
두 경로가 생성·조회 응답의 시간, 수명, 권장 조회 간격과 도구 결과 형식을 공유한다.
도구 오류는 `completed`와 `isError`, 실행 증거가 없는 경우는 `failed`와 JSON-RPC 오류로 구분한다.
작업 진행 push와 구독은 광고하지 않는다.

- 같은 checkout에서 `oms_peer_start`의 `kind=auto`가 예약한 최상위 비동기 호출에
  [MCP 서버](../crates/oms-mcp-server/src/peer.rs)가 `grant_id:request_id`를 반환한다.
  응답 내용이 task 형태여도 실행 영수증으로 해석하지 않는다.
- [기존 수신 경로](../crates/oms-command-peer/src/auto_consult/background.rs)가 매번 grant 세대와
  원래 호스트 세션 주소를 검사한다. Task ID만으로 권한을 얻을 수 없다.
  주소는 같은 OS 사용자 안의 전달 경계다. 호스트가 세션을 바꾸고 기존 프로세스의 환경을 갱신하지 않는 경우에는 Tasks를 꺼 둔다.
- `tasks/get`의 진행 조회는 ACK를 남기지 않는다. 최종 응답을 돌려줄 때 기존 수신 확인을 남긴다.
  응답 전송이 끊겨도 같은 ID로 다시 읽을 수 있다. ACK는 패치 승인이나 게시 권한과 무관하다.
  `tasks/update`는 입력을 요청하지 않으므로 알 수 없는 키를 무시한다.
  `tasks/cancel`은 취소 요청을 접수한다. 이미 끝난 grant 결과의 알림을 지우지 않는다.
- 구버전, 비협상 클라이언트, 다른 checkout, 명시적 전달 라벨만 있는 요청, 생성 시각이 없는 과거 기록은
  기존 `auto_status`, `auto_result`, `auto_cancel`과 CLI를 사용한다.
  별도 DB나 예약, wakeup, 서버 polling은 없다. 확장을 끄면 같은 조회 경로를 계속 쓸 수 있다.

| 관측된 결과 | Tasks 표시 |
|---|---|
| queued, running, cancelling | working. `statusMessage`로 구분 |
| cancelled | cancelled |
| done | completed, `tasks/get.result`에 원문 텍스트 |
| failed, timed_out | completed, 도구 오류 `isError=true` |
| unknown, unsettled | failed, 실행 근거를 확인하지 못한 내부 오류 `-32603`. 재시작 없음 |

## N11 · A2A 1.0.1 상호운용 시험

### 로컬 자문

[`oms consult --a2a`](../crates/oms-command-peer/src/auto_consult/a2a.rs)는 표준 JSON-RPC 본문
한 건을 표준 입력에서 EOF까지 읽는다(32 KiB 이하). HTTP 바인딩과 외부 에이전트 검색은 제공하지 않는다.
호출자는 CLI에서 세션과 경로를 고르고, 재시도 시 `--auto-status`에서 확인한 승인 세대를
`--grant-id`로 고정한다. 아래는 이미 승인된 네이티브 제공자에게 요청을 예약하는 입력 예시다.

```json
{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{"message":{"messageId":"parse-1","role":"ROLE_USER","parts":[{"text":"Which parser loses the last record?"}]},"configuration":{"returnImmediately":true}}}
```

- `messageId`는 해당 승인 안의 요청 ID다. 4,096바이트 이하의 텍스트 한 부분만 허용한다.
  같은 요청을 CLI·MCP로 재시도해도 예약을 공유한다. 후속 질문은 새 ID와 원래 `contextId`를 쓴다.
- `GetTask`와 `CancelTask`는 `params.id`에 반환된 `grant:request`를 넣는다.
  원래 세션을 다시 확인한다. 완료된 답은 텍스트 artifact로 읽고 수신을 기록한다.
  취소 요청은 종료 확인까지 작업 중으로 표시한다. 완료 후 취소에는 오류 `-32002`를 반환한다.
- [실행 회귀](../crates/oms/tests/native_entry_contract.rs)는 가짜 CLI를 쓴다. 로컬 교환 8쌍을
  공식 Python SDK의 protobuf 타입으로 읽었다. 전체 적합성은 미검증이다.
- 별도 로컬 release 빌드에서 동일 가짜 CLI로 경로별 16회씩 번갈아 실행했다. 제출·대기 조회·
  결과 수신 중앙값(ms)은 CLI 63.59·56.57·58.46, 로컬 A2A 65.02·56.56·56.84였다.
  CLI의 전체 상태와 단일 작업 조회는 범위가 다르며 공유 호스트 측정값으로 우열을 판단할 수 없다.

### 외부 연결 계약 시험

외부 주소와 카드 검증은 [시험](../crates/oms-command-peer/tests/a2a.rs)과
[오프라인 fixture](../crates/oms-command-peer/tests/hello-world-v1.json)에서만 다룬다.
[공식 Python HelloWorld](https://github.com/a2aproject/a2a-samples/tree/81e5f1bec7f6e47ff3e48ad4c3d405479337e002/samples/python/agents/helloworld)의
`uvicorn.run`을 생략하고 `a2a-sdk 1.4.1`과 HTTPX ASGITransport로 프로세스 안에서 시험했다.
DNS 조회, 연결, bind와 listen은 비활성화했다. 전체 시험 기한은 5초였다.
모델과 실제 계정은 사용하지 않았다.

공식 예제에서 수집한 교환을 다시 확인하려면 위 JSON과 같은 구조로 카드와 세 요청·응답을 담은
16 KiB 이하의 파일을 준비한다. 예제의 원래 인터페이스와 입력을 유지한다. 시험은 카드 확인 후 주소를
`https://reference.invalid/rpc`로 바꿔 메모리에서만 처리한다.
`OMS_A2A_CAPTURE`에 절대 경로를 지정한 뒤 다음 두 시험을 실행한다.

```sh
cargo test --locked --offline -p oms-command-peer --test a2a -- --include-ignored
cargo test --locked --offline -p oms-command-peer --test peer_contract project_auto_consult_replays_one_read_only_native_call -- --exact
```


[A2A 명세 §8–9](https://a2a-protocol.org/latest/specification/)에 따라
`/.well-known/agent-card.json` 조회 후 `A2A-Version: 1.0`으로 `SendMessage`, `GetTask`, `CancelTask`를 호출했다.
`returnImmediately: true`로 제출한 작업의 `SUBMITTED` 응답에서 ID를 얻고 같은 작업의 `COMPLETED`와 텍스트 artifact를 확인했다. 완료 뒤 취소는 `-32002`로 거절됐다.
이 예제는 진행 중 취소도 구현하지 않는다. 원본과 식별자·설명을 정규화하고 선택 필드를 줄인 fixture를
[공식 SDK descriptor](https://github.com/a2aproject/a2a-python/blob/a8e12763ce8648797b93b217226457c49218fd97/src/a2a/types/a2a_pb2.py)의
[메서드별 protobuf 타입](https://github.com/a2aproject/A2A/blob/36bf3f4f95186af959b7af350ae262d1b58ceb0c/specification/a2a.proto)으로 검증했다.

[오프라인 클라이언트](../crates/oms-command-peer/tests/support/a2a.rs)는 이 표본의 텍스트 교환만 재생한다.
[Peer 실행 시험](../crates/oms-command-peer/tests/peer_contract.rs)의 모의 CLI가 실제 checkout grant의
예약된 요청 ID로 표본을 읽는다. 같은 요청의 결과를 다시 읽어도 예약과 실행은 한 번이다.
메시지 직접 응답, 진행·대기·취소·실패, 잘못된 응답 ID, 기한 경과는 합성 사례다.
취소 응답 유실 시 `GetTask`로만 복구하고 제출을 반복하지 않는 경우도 모의 시험이다. 기존 CLI grant로는 외부 서버에 연결할 수 없다.

실제 transport를 연결하려면 기존 grant·공유 범위·예산과 실행 영수증에 대상 주소, 계정, operation, 외부 task와 context를 묶어야 한다.
카드 설명은 권한이 없다. fixture는 고정 HTTPS 주소와 평문 한 부분만 허용하고 loopback, 다른 주소, redirect,
다른 버전·tenant, 인증 요구, 파일·URL 부분을 거부한다. 실제 배포 전에는 DNS 재검증과 주소 고정, 인증정보 전달 차단,
중단·불명확한 결과의 재조회와 중복 실행 방지를 별도로 검증해야 한다.

## 검증 범위

- 모의 회귀 시험을 통과했다. ACP 상태 기계, doctor, fake agent의 권한·취소·기한,
  MCP protocol golden, discovery, handoff, raw path, 응답 위장, 취소와 detached peer의 CLI·MCP 재조회가 포함된다.
- A2A 표본 재생은 `cargo test --locked -p oms-command-peer --test a2a`,
  승인과 재조회는 `cargo test --locked -p oms-command-peer --test peer_contract project_auto_consult_replays_one_read_only_native_call`로 확인한다.
- [MCP 공식 도구](https://github.com/modelcontextprotocol/conformance) 0.1.16의 2025-11-25 서버 검사 중
  initialize, ping, tools-list, resources-list 4건을 임시 loopback 중계로 stdio 서버에 전달해 통과했다.
  같은 도구의 `server --suite all` 32개 시나리오에서는 검사 6건 성공(위 4건과 임시 중계의 주소 검사 2건),
  25건 실패(미제공 메서드 10건, 시험 전용 도구·리소스 등 15건), 경고 2건과 정보 3건을 기록했다.
  중계의 동작은 OMS의 HTTP 지원을 입증하지 않는다. 전체 적합성 통과로 판정하지 않았다.
  `@modelcontextprotocol/core` 2.4.0으로 4개 프로필의 2026-07-28 탐색·목록·리소스 응답 22건을 검증했다.
  세션과 패널 변경을 반영한 통합 바이너리에서 다시 확인했다. 두 UI 프로필에서 v52를 조회했고 임시 중계는 종료했다.
- [Tasks 2026-07-28 JSON Schema](https://github.com/modelcontextprotocol/ext-tasks/blob/main/schema/2026-07-28/schema.json)
  (Git blob `1d0ec255bbcc5744264be53bba0e09e7eb8a5615`)와 Draft 2020-12 검증기로
  stdio 생성 결과 2건과 조회 5쌍, 갱신·취소 각 1쌍을 확인했다. 총 16건에는 실행 중, 취소, 정상 종료,
  종료 기록 유실, 도구 오류가 포함된다. 모의 실행이며 전체 Tasks 적합성 시험은 별개다.
- [ACP v1.38.0 스키마](https://github.com/agentclientprotocol/agent-client-protocol/releases/tag/schema-v1.38.0)로
  설정·기존 모드·기한 경과 3개 교환의 메시지 38개를 검증했다.
- [A2A 공식 TCK](https://github.com/a2aproject/a2a-tck/tree/5e6f37c2d38eb3d7684686243c34d365c83df49b)에서
  카드, 요청 세 건, 결과 두 건, 취소 오류 검사를 골라 공식 예제와 정규화한 표본 양쪽에서 통과했다.
- **NOT_RUN** · 전체 Tasks 및 A2A 적합성 시험, 외부 전송, 실제 모델 실행과 장시간 효과 측정.
- 제품과 회귀 시험에는 새 의존성이 없다. 공식 예제 확인에만 별도 임시 환경을 썼다. 각 adapter를 되돌려도 기존 실행 영수증, grant와 승인 기록은 보존한다.

### AGY 단일 턴 이벤트

선택적으로 `OMS_AGY_OUTPUT_FORMAT=stream-json`을 설정하면 네이티브 AGY print
경로가 NDJSON을 읽는다. 기본값은 `json`이다. 이벤트당 최대 1 MiB이며 초기화와
같은 conversation의 최종 성공 결과 하나가 필요하다. 도구 내용은 진행 알림에
넣지 않는다. 성공한 최종 결과의 사용량만 반영하고 누락은 미측정으로 둔다.
초기화 모델은 실제 응답 모델의 증거가 아니다. 잘못된 스트림을 자동 재실행하지 않는다.
기존 대화 재개 경로를 유지한다. 지속적인 양방향 입력과 실계정 검증은 미지원 범위다.
