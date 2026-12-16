# Native-first 협업 전환

일반 작업은 선택한 CLI에서 시작한다. 편집, 계획, subagent와 context 관리는
해당 CLI의 기능을 사용한다. 독립적인 진단이나 검토가 도움이 되면 허용된
동료에게 질문하고, 그동안 다른 작업을 진행할 수 있다. 호출이 없는 작업도
정상이다. OMS는 원래 요청과 응답의 연결, 권한, 격리, 한도와 증거를 관리한다.

Git 작업 트리에서 대화형 `oms`는 CLI 하나를 시작한다. 세션 화면과
Room이 필요하면 `oms panel --layout split`을 사용한다.

## 선행 구현과 현재 경로

초기 조사 기준은 [main 3ca60e14](https://github.com/eightmm/oh-my-setting/commit/3ca60e1439fa40bc04920f8dd2f8ed7d0ec83188)이다.
워크스페이스의 54개 crate를 목록화하고 아래 실행 경로, 호출부, 설정, 설치
등록과 회귀 테스트를 추적했다. 모든 파일을 줄 단위로 감사한 범위는 아니다.

- [#876](https://github.com/eightmm/oh-my-setting/issues/876)과
  [#878](https://github.com/eightmm/oh-my-setting/pull/878)에서 이미 단독
  세션용 읽기 전용 grant, 요청 예약, 재사용과 한 번의 추가 질문이 도입됐다.
  기존 단독 호출에 Plan이 필요하다는 전제를 버렸다.
- [#917](https://github.com/eightmm/oh-my-setting/pull/917)과
  [#920](https://github.com/eightmm/oh-my-setting/pull/920)은 명시적으로
  격리한 쓰기 작업자의 질문을 소유자가 검증하고 실행하는 경로를 다룬다.
  서명된 실행 증거, 작업 버전, lease와 예약을 검사하는 경로는 격리 계약에 속한다.
- [#949](https://github.com/eightmm/oh-my-setting/pull/949)의 저장소 잠금과
  기존 결과 정산을 재사용한다. 별도 큐 서버와 권한 DB를 만들지 않았다.
- [#887](https://github.com/eightmm/oh-my-setting/issues/887),
  [#888](https://github.com/eightmm/oh-my-setting/issues/888),
  [#950](https://github.com/eightmm/oh-my-setting/pull/950)과
  [#953](https://github.com/eightmm/oh-my-setting/pull/953)은 후보 선택,
  사용량 귀속과 통제된 평가의 선행 작업이다. 새 비교도 기존 ExperimentContract
  검증기와 매칭 통계를 사용한다.

| 경로 | 유지 및 통합 | 제거하거나 기본 경로에서 분리한 동작 |
|---|---|---|
| [panel](../crates/oms-command-panel/src/native_panel.rs), [session](../crates/oms-context-session), Room | 실제 세션 재접속, 선택한 계정과 모델, 소유권 교체 시 증거 검사 | 자동 동료 창 생성, 기본 권한 확대, 과제 없는 세션에 가상 사용자 지시 전달 |
| [hooks](../crates/oms-command-hooks/src), [설치](../crates/oms-command-lifecycle/src), [global rules](../rules/global-AGENTS.md), [skill](../custom-skills/oms-agent-harness/SKILL.md) | 명령 보호, 동시 Git 이동 방지, 문법과 실패 증거, handoff | Main 편집 금지, 의무 위임·역할·Plan 안내, Stop에서 계속 작업하도록 강제하는 결정 |
| [peer](../crates/oms-command-peer/src/auto_consult.rs), [supervisor](../crates/oms-supervisor), [MCP](../crates/oms-mcp-server/src/peer.rs) | 기존 native 실행기, 계정 고정, 격리된 읽기, scrubber, 호출 영수증 | 사전 지정한 상대와 Plan이 있어야 추가 질문을 할 수 있던 제약 |
| [역할](../roles), [plan](../crates/oms-command-plan), [autonomy](../crates/oms-command-autonomy) | 직접 요청한 역할 템플릿, 병렬 쓰기 범위와 승인, 이전 작업 재조정 | 일반 세션 시작과 단독 협업에 역할, Council, 작업 분해를 요구하지 않음 |
| [panel-core](../crates/oms-panel-core/src/consultations.rs), [state](../crates/oms-command-state/src/state_projection.rs), [runtime](../crates/oms-runtime/src/experiment/collaboration.rs) | 양쪽 화면이 같은 호출 상태를 읽고, 실험은 같은 조건의 결과를 비교 | 추정한 자식 상태나 호출 횟수를 품질 근거로 사용하지 않음 |

[provider-capabilities](../config/provider-capabilities.json)는 fixture 근거와
미확인 기능을 구분한다. [panel-routing](../config/panel-routing.json)은 패널의 명시적 배정에,
[role-contracts](../config/role-contracts.json)는 선택한 역할의 읽기 전용 여부를 확인할 때
사용한다. 일반 네이티브 실행은 CLI 설정을 상속한다. 계정을 지정한 실행, Pi 게이트웨이,
승인한 경로를 이어받는 교체 작업에서는 모델을 고정할 수 있다. 자동 자문은
사용자가 허용한 모델을 사용한다.

## 실행과 복구

운영자가 자신의 터미널에서 해당 체크아웃과 공유 범위를 승인한다. 아래의
`MODEL`은 사용할 수 있는 정확한 모델명으로 대체한다. 사용자 기본 한도 설정은
프로젝트를 활성화하지 않는다.

```bash
oms consult --set-defaults --timeout-seconds 120 --cooldown-seconds 600
oms consult --allow-auto --share-project --committed-only --max-calls 6 \
  --max-concurrent 2 --max-depth 2 --to claude:model=MODEL --to codex:model=MODEL
```

- 기본 공유 범위는 추적 중인 파일과 로컬의 추적된 변경이다. `--committed-only`는
  각 요청 예약 시점의 커밋을 사용한다. 질문 본문은 별도로 전달되므로 공유를
  허용한 내용만 넣는다. 모델에 전달되는 파일은 일회용 worktree에서 열리고,
  쓰기 작업은 별도 권한과 범위를 가진 `peer-delegate`를 사용한다.
- Codex, Claude와 Pi는 기본 계정 또는 명시한 등록 계정에 고정한다.
  `PROVIDER:effort=LEVEL:model=MODEL:account=ID`로 선택할 수 있다.
  AGY는 계정 선택을 지원하지 않는다. 하나의 grant에 여러 계정과 모델을 포함하여
  최대 16개 조합을 지정할 수 있다. `--auto --to codex:account=work`처럼
  허용 목록에서 범위를 좁힐 수 있다. 여러 자동 후보가 있으면 실행파일, 계정 및 모델 가용성, 최근 실패,
  cooldown과 관측 가능한 Codex quota를 참고한다. 같은 조건이면
  `OMS_CONSULT_PROVIDER`와 같은 세션·작업에서 수신한 최근 응답을 우선하고
  승인 목록의 순서를 따른다. 재시도는 원래 대상을 유지한다. 모델 품질이나
  다음 요청의 가격은 응답 성공 여부나 소요 시간만으로 추정하지 않는다.
- 알려진 API 과금 환경변수는 운영자가 grant에 `--allow-api`를 명시한 경우에만
  허용한다. native CLI의 계정 요금제나 내부 결제 설정은 OMS가 보증할 수 없다.
  공개 API나 다른 계정으로 자동 전환하지 않는다.
  Pi는 항상 `--allow-api`와 `pi:model=BACKEND/MODEL`이 필요하다.
  응답자가 보고한 경로와 정상 종료를 검사한다. 서버가 실제 사용 모델을
  보고하지 않은 경우 경로만으로 실제 사용 모델을 확정하지 않는다.
- 총 1–64회, 비동기 동시 1–4개, 깊이 1–3(기본 2), timeout 1–3600초,
  제안 간격 60–86400초를 지원한다. 프로젝트 설정이 사용자 기본값에 우선한다.
  단독 진행 요청을 존중한다. 세션에서 `OMS_COLLABORATION_AWARENESS=0`은
  선택 제안을 끈다. 접근 차단은 `oms consult --disable-auto`로 수행한다.

```bash
oms consult --auto-status
oms consult --auto --async --request-id parse-1 --prompt "Which parser loses the last record?"
oms consult --auto-status --request-id parse-1
oms consult --result --request-id parse-1
oms consult --auto --async --request-id parse-2 --follow-up parse-1 --prompt "Which input distinguishes the two explanations?"
oms consult --cancel --request-id parse-2
```

원래 세션의 요청 상세 조회는 수신을 기록하지 않는다. `revision.basis`는 예약한 커밋,
`head`는 조회 시점의 HEAD다. `comparison`은 `same_commit`, `changed` 또는
`unknown`이다. 일치는 미커밋 편집까지 보장하지 않는다. 추적 편집을 포함하거나
근거가 빠지면 비교할 수 없다. 후속 질문의 `previous_basis`는 이전 답의 기준이다.
터미널 패널에서도 원래 세션이 자문 상세를 열 때만 같은 비교를 수행한다.

`--committed-only`의 첫 요청에서 선택한 커밋은 중첩 질문과 복귀에도 유지된다.
동일한 요청 ID는 HEAD가 이동해도 기존 예약을 재사용한다. 새 ID로 같은 질문을
다시 보내려면 새 최상위 요청과 이전 요청의 기준 커밋이 모두 확인되고 서로 달라야
한다. 재검토는 명시적으로 요청하며 별도 한도를 쓴다.

[협업 상태](GRANT-STATUS.md)에서 `--auto-status`의 사유와 `--expires-at`의
만료 조건을 확인할 수 있다. 승인 예산과 유효기간은 자동 갱신되지 않는다.
[선택적 MCP Tasks](NATIVE-PROTOCOLS.md)로 같은 요청을 조회하거나 취소할 수 있다.

`oms_peer_start`도 `kind=auto|auto_status|auto_result|auto_cancel`을 지원한다.
질문은 `prompt`, 요청 식별자는 `request_id`, 앞선 요청은 `follow_up`이다.
`peer_if_needed=auto`로 응답자가 별도 질문을 할 수 있게 한다.
조회와 동시에 수신을 기록하는 동작은 이 도구에서 처리한다. 기존 읽기 전용
`oms_peer_result`는 기존 operation ID 계약을 유지한다. native MCP 서버는
프로세스 인자에 질문을 싣지 않고 저장소에 예약한다. 일반 subprocess executor는
이 작업을 거절한다. CLI의 직접 인자는 로컬 프로세스 목록에 보일 수 있다.

1. 같은 ID와 질문을 재제출해도 예약은 한 번이다. 분리 실행기가 인수하기
   전이면 복구할 수 있다. 인수 후 소유 잠금이 사라지면 `--auto-status`에서
   `unknown`으로 표시한다. 수신과 취소 시 확인한 소실은 기록에도 반영한다.
   일반 hook과 화면은 실행기 잠금을 검사하지 않는다.
   실패, 취소, 불명확한 실행도 한도를 차감한다. 기존 승인과 호출 기록을
   확인한 뒤에만 새 grant로 교체한다.
2. native 세션 식별자가 없는 호스트에서는 제출과 수신에 같은 `--session ID`를
   쓴다. 패널의 검증된 교체는 같은 Room 참여자를 유지하므로 새 provider에서도
   수신할 수 있다. 이 주소는 동일 사용자 안의 전달 구분이다. OS 사용자 인증은
   별도다. 다른 체크아웃이나 별개 세션으로 답변을 자동 전달하지 않는다.
3. 수신은 다시 읽을 수 있다. 후속 질문은 동일 대상의 직전 답변 하나를
   신뢰하지 않는 근거로 전달한다. `--task-id`를 명시한 경우 동일 Plan과 작업
   revision을 확인한다. 이미 끝난 요청에서 `--cancel`은 답변을 읽지 않고
   알림만 해제한다. 취소와 권한 철회는 활성 비동기 실행의 supervisor에
   전달된다. 이미 실행 중인 동기 호출은 자체 종료 규칙을 따른다.
4. `oms consult --auto --async --peer-if-needed auto --request-id parse-3 --prompt "Explain this ordering."`은
   비동기로 제출한다. 첫 응답자가 질문을 반환하면 별도의 동료에게 한 번
   질문하고 원래 모델로 복귀한다. 직접 답하면 한 번, 추가 질문과 복귀까지
   하면 세 번을 공유 한도에 기록한다. 격리된 하위 프로세스에 grant를 넘기지
   않는다. 같은 grant의 동시 실행 자리는 한 개만 사용한다. 첫 응답의
   질문과 중간 답변은 별도 수신 항목으로 열지 않는다. 최종 답변의 모델,
   계정, effort와 `--committed-only`의 기준 커밋은 첫 요청과 일치해야 한다.
   깊이 3을 승인한 경우 두 번째 동료가 독립적인 질문을 다른 provider에
   보내고 복귀할 수 있다. 이때는 총 5회를 차감한다. 중복 질문, 이미
   참여한 provider로의 순환과 예약을 넘어서는 호출은 거부한다.
   `--async`를 생략하면 동기 방식이다.

## 별도 승인을 받은 쓰기 작업

승인한 파일 범위와 검증 명령을 지정하면 다른 worktree에서 수정하는 동안
원래 세션이 계속 작업할 수 있다. 아래는 예시다.

```bash
oms peer-delegate --async --request-id parse-fix --to claude --scope src/parser.rs \
  --verify "cargo test parser" --prompt "Preserve the final unterminated record."
oms peer-delegate --result --request-id parse-fix
```

- 이 명령은 쓰기를 명시적으로 허용한 경우에 사용한다. 읽기 자문 grant에는
  쓰기 권한이 없다. MCP의 읽기 도구로 이 명령을 시작할 수 없다.
- 원래 체크아웃의 HEAD와 요청 내용에 묶인다. 기존 실행기가 수정과 검증을
  수행하고 패치와 증거를 돌려준다. 결과 확인과 패치 승인은 별개다.
- 동일한 최상위 경로를 공유하는 비동기 쓰기는 충돌로 거절된다.
  `--cancel`은 실행 중인 요청의 중단을 요청한다. 취소가 확인되면 패치는 비워 두고
  worktree를 보존한다. 실행기 소실 시 같은 ID로 자동 재실행하지 않는다.
  종료 후 `--cancel`은 안내를 닫고(`dismissed`), `--result`는 수신을 기록한다(`received`).
  재조회하거나 나중에 알림을 닫아도 수신 기록은 유지된다. 과거 기록에 없는 수신 상태는 추정하지 않는다.
- 제출과 수신에 같은 세션을 사용한다. 세션 ID가 없으면 제출 전
  `OMS_SESSION_ID`를 지정해야 한다. 주소가 있는 세션은 최근 결과 16개까지
  다음 지원 이벤트에서 안내받을 수 있다. 세션 ID 없이 생성된 과거 영수증은 직접 조회할 수 있다.

## 세션 안에서 보이는 정보

프로젝트에 `.oms` 디렉터리와 구분 가능한 세션 주소가 있을 때 결과를 안내한다.
격리된 실행 자식에게는 안내하지 않는다. 읽기 grant에 여유가 있을 때만
[observer](../crates/oms-command-hooks/src/observer.rs)는 같은 명령의 세 번째
실패, 편집 후 검증 결과, 저장 증거가 있는 작업 차단과 검토 진입,
`--discovered-from`으로 등록한 추가 과제를 감지한다. 최대 네 명령의
실패를 구분한다. 같은 작업 디렉터리에서 보고된 편집 경로가 검증 전 세 디렉터리에
걸치면 범위 확대를 기록한다. 확인되지 않은 경로나 모델의 의도는 사용하지 않는다.

최대 네 건의 신호를 세션별로 두 시간 보관한다. 시간은 신호를 만료하는 데만 쓴다.
먼저 미수신 결과를 안내하고, 이후 지원되는 도구 응답이나 재개 시점에 보류한 신호를 확인한다.
이미 안내한 미수신 자문이 남아 있어도 모든 결과의 과제와 새 신호의 과제가 다르면 제안할 수 있다.
과제 근거는 자문의 `--task-id`, 실행 환경의 `OMS_TASK_ID` 또는 확인된 과제 영수증이다.
근거가 빠졌거나 미수신 위임 결과가 있으면 기다린다. 알림은 수신 확인이나 닫기를 대신하지 않는다.
제안 직전에만 승인 세대와 호출자, 로컬 실행 파일·계정·모델 경로를 확인한다. 상세 상태에서
`no_eligible_peer`와 대상별 원인을 확인할 수 있다. 최근 상태가 없는 계정의 실제 로그인과 잔여량은 미확인이다.

같은 명령의 성공이나 차단 해제 기록은 해당 문제를 지운다. 최근 여덟 건의 문제별 중복 억제와
세션 전체의 안내 간격은 독립적이다. 같은 세션에서 자문이 실행 중이면 새 실패나 작업 전환을
발견한 시점의 요청 집합과 현재 집합이 일치하고 예산과 빈자리가 있을 때만 안내한다.
이후에 생긴 호출이 문제를 이미 다룰 수 있기 때문이다. 질문의 의미가 같은지는 추정하지 않는다.
[Codex PostToolUse](https://developers.openai.com/codex/hooks/)와
[Claude Code PostToolUseFailure](https://code.claude.com/docs/en/hooks#posttoolusefailure)는
추가 문맥을 반환할 수 있다. Pi와 AGY의 관찰 전용 경로는 다음 PiContext 또는 PreInvocation을 기다린다.
지원되는 다음 callback이나 재개 시점에 수신 명령을 안내하며, hook이 직접
모델을 호출하거나 턴을 차단하지 않는다.

목표와 미해결 항목은 현재 task, Room과 handoff에서 가져온다. 별도 목표를
추측하지 않는다. 질문과 답변은 사용자 전용 grant 및 기존 실행 증거에 두고
hook 상태는 제한된 digest와 카운터만 유지한다. 패널은 `dashboard.collaboration`에
예약 상태, 부모 요청, 관측된 호출 방향과 최근 제안을 표시한다. 원문과 계정
정보를 새 그래프에 복사하지 않는다. 표시 개수와 크기 한도로 일부 내역이
생략될 수 있다. [터미널 패널](TERMINAL-PANEL.md)에서 세션, 변경사항, 검증,
quota와 승인 상태를 함께 확인할 수 있다.

## 호환성과 평가

기존 `lead-main` 세션 기록과 실행 중인 lease는 유지한다. 같은 체크아웃의
실행기를 함께 갱신한다. OMS가 소유한 이전 설치 항목만 회수하며 사용자가
변경한 hook과 스킬은 보존한다. [설치 및 실행 변경](NATIVE-REDUCTION.md)과
[기존 승인 복구](GRANT-STATUS.md)를 참조한다.

호스트의 실시간 wakeup이나 숨은 native 자식 상태는 가정하지 않는다.
[네 조건 비교 실험](NATIVE-BENCHMARK.md)은 관찰한 호출과 결과 활용, 압축과
세션 복구, 검증 결과를 분리한다. 모의 실험으로 실제 성공률과 지연을 추정하지 않는다.

## 수신한 자문과 작업 근거 연결

성공한 비동기 답변을 수신한 뒤 같은 소유 세션에서 `oms consult --auto-status --request-id ID`를 조회하면
`evidence_ref`가 나온다. 같은 승인 세대와 요청의 재조회에는 같은 값이 나온다.
기존 인수인계나 패치 검증을 `oms journal observe`로 기록할 때 필요하면 이 값을
`--operation-id`로 사용하고 `--decision adopted` 또는 `--decision rejected`를 명시한다.
예를 들어 캐시 키 가설을 반증한 시험이 통과했다면 시험의 `--verification-status passed`와
조언의 `--decision rejected`를 함께 기록할 수 있다. 원래 실행 식별자가 필요한 기록은 덮어쓰지 않는다.
참조값 자체는 판정이나 승인 권한이 없다. 집계에는 같은 참조를 한 번만 연결하고
[평가 입력](NATIVE-BENCHMARK.md)의 실험별 해시와 판단 근거를 별도로 검증한다.

## 자문 목적과 판단 기록

기존 승인 안에서 `oms consult --auto --async --request-id check-parser --intent diagnosis --prompt "Compare the parser hypotheses"`처럼 목적을 선택할 수 있다.
MCP의 `oms_peer_start`에서는 `kind=auto`와 `intent`를 쓴다.
별도 지정이나 기존 대화가 없으면 같은 제공자·계정·모델과 같은 상태 점수를 가진
승인 후보 안에서만 effort를 비교한다. Codex와 Claude의 `exploration`, `synthesis`는
`low`, `diagnosis`, `challenge`, `verification`, `review`, `performance`는 `high`를
선호한다. 해당 후보가 없거나 `alternative`, `implementation`, `research` 또는 목적 생략이면
기존 선택을 유지한다. 제공자 간 effort 등급을 환산하지 않는다. 읽기 권한은 그대로다.
같은 요청 ID로 다른 목적을 명시하면 거절한다. 재조회는 실행을 추가하지 않는다.

상충하는 의견은 같은 조건에서 재현 가능한 검증으로 구분한다. 기존 인수인계나
검토에 판단을 남길 때 `journal observe`의 `--operation-id`에 자문 영수증의
`evidence_ref`를 사용한다. `oms journal show --decisions --json`은 이 참조별로
판단 문구와 검증 상태를 보여준다. 채택, 부분 채택, 기각, 보류, 대체, 미사용은
선택적 판단 문구다. 알림, 열람, 참조 형식만으로 채택이나 검증을 인정하지 않는다.
같은 원본을 재등록해도 별도 근거로 세지 않는다.
