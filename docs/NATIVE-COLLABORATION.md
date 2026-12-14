# Native-first 협업 전환

일반 작업은 선택한 CLI에서 시작한다. 편집, 계획, subagent와 context 관리는
해당 CLI의 기능을 사용한다. 독립적인 진단이나 검토가 도움이 되면 허용된
동료에게 질문하고, 그동안 다른 작업을 진행할 수 있다. 호출이 없는 작업도
정상이다. OMS는 원래 요청과 응답의 연결, 권한, 격리, 한도와 증거를 관리한다.

## 기준선과 선행 구현

기준은 [main 3ca60e14](https://github.com/eightmm/oh-my-setting/commit/3ca60e1439fa40bc04920f8dd2f8ed7d0ec83188)이다.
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
| [agent-role](../crates/oms-command-agent-role), [plan](../crates/oms-command-plan), [autonomy](../crates/oms-command-autonomy) | 직접 요청한 역할 템플릿, 병렬 쓰기 범위와 승인, 이전 작업 재조정 | 일반 세션 시작과 단독 협업에 역할, Council, 작업 분해를 요구하지 않음 |
| [panel-core](../crates/oms-panel-core/src/consultations.rs), [state](../crates/oms-command-state/src/state_projection.rs), [runtime](../crates/oms-runtime/src/experiment/collaboration.rs) | 양쪽 화면이 같은 호출 상태를 읽고, 실험은 같은 조건의 결과를 비교 | 추정한 자식 상태나 호출 횟수를 품질 근거로 사용하지 않음 |

[provider-capabilities](../config/provider-capabilities.json)는 fixture 근거와
미확인 기능을 구분한다. [panel-routing](../config/panel-routing.json),
[role-contracts](../config/role-contracts.json)와
[task-routing-rules](../config/task-routing-rules.json)는 기존 추천과 명시적인
배정에서 읽는다. 일반 네이티브 실행은 CLI 설정을 상속한다. 계정을 지정한 실행, Pi 게이트웨이,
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
- 총 1–16회, 비동기 동시 1–4개, 깊이 1–3(기본 2), timeout 1–3600초,
  제안 간격 60–86400초를 지원한다. 프로젝트 설정이 사용자 기본값에 우선한다.
  단독 진행 요청을 존중한다. 세션에서 `OMS_COLLABORATION_AWARENESS=0`은
  선택 제안을 끈다. 접근 차단은 `oms consult --disable-auto`로 수행한다.

```bash
oms consult --auto-status
oms consult --auto --async --request-id parse-1 --prompt "Which parser loses the last record?"
oms consult --result --request-id parse-1
oms consult --auto --async --request-id parse-2 --follow-up parse-1 --prompt "Which input distinguishes the two explanations?"
oms consult --cancel --request-id parse-2
```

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
  `--cancel`은 실행 중인 요청을 중단한다. 취소가 확인되면 패치는 비워 두고
  worktree를 보존한다. 실행기 소실 시 같은 ID로 자동 재실행하지 않는다.
- 제출과 수신에 같은 세션을 사용한다. 세션 ID가 없으면 제출 전
  `OMS_SESSION_ID`를 지정할 수 있다. 주소가 있는 세션은 최근 결과 16개까지
  다음 지원 이벤트에서 안내받을 수 있다. 주소 없는 터미널은 직접 조회한다.

## 세션 안에서 보이는 정보

프로젝트에 `.oms` 디렉터리와 구분 가능한 세션 주소가 있을 때 결과를 안내한다.
격리된 실행 자식에게는 안내하지 않는다. 읽기 grant에 여유가 있을 때만
[observer](../crates/oms-command-hooks/src/observer.rs)는 같은 명령의 세 번째
실패, 편집 후 검증 결과, 저장 증거가 있는 작업 차단과 검토 진입,
`--discovered-from`으로 등록한 추가 과제를 감지한다. 최대 네 명령의
실패를 구분하고 다른 응답을 기다리는 동안 제안 한 건을 보관한다. 시간 경과,
긴 계산과 토큰 사용량으로 정체를 판정하지 않는다. 중복 이벤트를 걸러내고
짧은 제안을 한 번 전달한다. 다른 세션이 요청을 기다리는 동안에도
공유 한도에 여유가 있으면 현재 세션에서 제안할 수 있다. 응답 도착은 제안 cooldown과 분리된다.
지원되는 다음 callback이나 재개 시점에 수신 명령을 안내하며, hook이 직접
모델을 호출하거나 턴을 차단하지 않는다.

목표와 미해결 항목은 현재 task, Room과 handoff에서 가져온다. 별도 목표를
추측하지 않는다. 질문과 답변은 사용자 전용 grant 및 기존 실행 증거에 두고
hook 상태는 제한된 digest와 카운터만 유지한다. 패널은 `dashboard.collaboration`에
예약 상태, 부모 요청, 관측된 호출 방향과 최근 제안을 표시한다. 원문과 계정
정보를 새 그래프에 복사하지 않는다. 표시 개수와 크기 한도로 일부 내역이
생략될 수 있다. [터미널 패널](TERMINAL-PANEL.md)에서 세션, 변경사항, 검증,
quota와 승인 상태를 함께 확인할 수 있다.

## 로컬 검토 단위와 후속 작업

각 단위는 앞 단위에 이어서 검토한다. 우선 기본 동작의 제약을 제거하고,
코드 의존성상 hook과 화면이 읽을 grant API를 먼저 분리했다.

1. **자문 실행과 전달** — 기존 `consult`에 비동기 예약, 수신, 취소, 제한과
   추가 질문을 통합한다. 과거 grant는 기본값으로 읽는다. 새 필드를 모르는
   구버전은 갱신된 grant를 거절할 수 있으므로 같은 체크아웃의 실행기를
   함께 갱신한다. 진행 중인 기록을 삭제하거나 강제로 재실행하지 않는다.
   모의 provider로 MCP 종료 이후 수신, 중복 방지, 재질문, 취소와 수신자
   변경을 검증한다. 실제 계정의 요금제와 인증 동작은 별도 검증 대상이다.
2. **기본 세션, hook과 화면** — 직접 편집과 native 권한을 기본으로 하고
   의무 정책과 중복 prompt를 제거한다. 설치 시 OMS가 소유한 과거 편집
   차단 등록만 해제한다. 사용자 등록, 기존 Room, Plan과 진행 중인 lease는
   유지한다. 설치 및 host adapter fixture, terminal parity, MCP App 테스트로
   확인한다. Codex와 Claude의 지원 이벤트를 사용하고 AGY 및 Pi는 가능한
   다음 경계에서 안내한다. 실제 호스트의 실시간 wakeup, 관측하지 못한
   설계 변경·범위 확대, 숨은 native 자식 상태는 미확인이다.
3. **평가와 운영 문서** — [A/B/C/D 실험](OMS-RUNTIME.md#native-collaboration-benchmark)을
   기존 평가기에 추가한다. 모의 7,208초 사례는 3,600초에 compaction을 기록하고
   7,202초에 결과 한 건을 적용한다. A 대비 D의 시간 차 8초는 입력한 수치다.
   호출 0건도 허용하며 누락된 비용을 0으로 채우지 않는다. 기존 실험은 기존
   축을 유지한다. 다음 단계는 사전에 승인된 실제 계정에서 동일 스냅샷과
   예산으로 30분 이상, 2시간 이상 구간을 반복 측정하는 것이다. 현재 자료로
   실제 성공률 향상이나 지연 감소를 결론 내릴 수 없다.


## 추가 검토 단위

4. **기본 정책과 설치 정리** — 이전 세션에서 작업 재개 시 발생하던
   자동 shadow 실행, Main 편집 거부 명령, 작업 유형을 추측하던 hook,
   별도 역할별 모델 파서와 복제 설정, 사용하지 않는 작업 크기 추정과
   중복 순서 계산을 삭제했다. 신규 일반 autopilot은 검토를 명시할 때만
   추가 모델을 부른다. 무인 실행과 게시 관련 검증 조건 및 저장된 계약은
   그대로 적용한다. 기존 Team에는 중간 Lead가 없어도 된다. 패널 전용
   오케스트레이션 스킬은 삭제하고 사용법을 협업 스킬에 통합했다. 업데이트가
   이전 설치 영수증의 경로 및 복사본 해시를 확인하며 사용자 변경분과
   별칭은 보존한다. 설치·롤백, 이전 설정 해제와 프로필 렌더링을 검사한다.
5. **네이티브 라우팅과 비동기 후속 질문** — 일반 CLI 호출에 역할 프리셋을
   넣지 않는다. 계정·모델·effort 선택은 승인한 후보 집합 안에서 수행한다.
   명시적인 검토와 배정에는 해당 독립성 조건과 지정 모델이 적용된다.
   세 단계 모의 실행으로 예산 차감, 원래 요청에 한 번만 알림, 재실행 방지,
   내부 단계의 별도 후속 질문 거부를 검증한다. 깊이 3의 모의 실행은
   Claude → Codex → AGY → Codex → Claude로 복귀하는 과정과 수신을 확인한다.
6. **세션 표시와 평가** — 새 native 세션은 `native-session`을 기록하며
   이전 `lead-main` 기록도 읽는다. Room과 세션의 신원이 맞을 때만 기존
   대화를 연결한다. 애플리케이션과 터미널은 관측된 세션과 호출을 같은
   projection에서 읽는다. 호스트가 실제 사용한 모델을 알 수 없으면
   실행 시 지정 모델과 구분한다. 실험은 30분·2시간 이후와 압축 전후를
   따로 집계하고 호출 시각과 협업 기회 시각을 구분한다. 사용자 개입과
   결과 유용성은 실험 관찰자가 기록한 경우에만 평가한다.
