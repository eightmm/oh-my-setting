# Native CLI와 OMS 비교 실험

[기존 실험 계약](OMS-RUNTIME.md#native-collaboration-benchmark)과
[오프라인 평가기](../crates/oms-runtime/src/experiment/collaboration.rs)를 사용한다.
실행 권한, 별도 데이터베이스, 모델 호출을 추가하지 않는다.

## 측정 순서

1. 과제별로 [계약 예시](examples/native-collaboration.json)의 스냅샷, 프롬프트,
   권한, 모델·계정·effort, 검증 조건, 비용 및 자원 상한을 실제 값으로 고정한다.
   처리 순서와 반복 seed를 미리 정한다. 비교 기준과 중단 기준도 실행 전에 기록한다.
2. 각 조건은 같은 Git tree의 독립된 작업 공간에서 시작한다.
   A는 OMS가 없는 프로필, B는 세션 기록만, C는 승인된 선택적 자문,
   D는 같은 권한에 관찰기를 켠 상태다. C와 D 모두 기존 수신함으로 결과를
   확인할 수 있다. 두 조건에서 같은 한도와 비동기 인도 경로를 사용하고
   C는 `OMS_COLLABORATION_AWARENESS=0`, D는 `OMS_COLLABORATION_AWARENESS=1`로 설정한다. 프롬프트에는 일반 개발 요청만 넣는다. 관찰자는 사용한
   기능과 검증 결과를 별도로 기록한다. 호출 0회도 성공할 수 있다.
3. `controls.phase`를 `smoke`로 두고 작은 버그 수정, 동시성 원인 분석,
   긴 리팩터링, 압축·재개를 먼저 확인한다. 실제 계정, 과제, 비용, 전송 범위의
   별도 승인이 없으면 실계정 실행은 보류한다. 승인한 평가에서 한도를 초과하거나
   구성이 달라지면 해당 셀을 `held`로 남기고 임의로 재실행하지 않는다.
4. 사전 기준을 통과한 뒤 별도의 미공개 과제로 `held_out` 계약을 만든다.
   `controls.smoke_report_digest`에 기존 결과의 정규 JSON SHA-256을 기록한다.
   평가기는 digest 형태와 각 실행의 계약 일치를 확인한다. 실제 사전 기준 통과,
   실계정 승인과 과제 분리는 실험 운영자의 증거로 확인한다.
5. `oms runtime experiment validate contract.json`으로 계약을 확인하고
   `oms runtime experiment evaluate contract.json observations.json`으로 평가한다.
   같은 seed끼리의 차이, 누락된 쌍, 표본 수를 함께 보고한다. 1,800초와
   7,200초 이상 구간은 겹친다. 압축 전후는 첫 압축 시각을 기준으로 구분한다.

## 오프라인 재생과 실행 준비

[모의 과제 12개](examples/native-smoke.json)는 버그 수정, 원인 진단, 리팩터링, 성능,
리뷰, 복구를 각 두 건씩 다룬다. [재생 예제](../crates/oms-runtime/examples/native_study/main.rs)와
회귀 시험이 같은 입력과 평가기를 사용한다. 저장소 루트에서 다음 명령으로 각각 예산과
미관찰 셀, 비교 결과, 재생용 계약과 관찰 행을 JSON Lines로 출력한다.

```bash
cargo run --offline --locked -q -p oms-runtime --example native_study -- --preview
cargo run --offline --locked -q -p oms-runtime --example native_study
cargo run --offline --locked -q -p oms-runtime --example native_study -- --export
```

별도의 쓰기 가능한 임시 디렉터리에서 내보낸 한 줄의 `contract`와 `results`를 각각
`contract.json`, `observations.json`으로 분리하면 아래 명령으로 그대로 재평가할 수 있다.
예제의 시간, 사용량과 검증 결과는 모두 합성값이다. 공개된 검증기 이름은 실제 비공개 시험을
대체하지 않는다. 모의 48셀은 입력과 통계를 점검한다. 모델의 코딩 실력은 측정하지 않는다.

```bash
oms runtime experiment validate contract.json
oms runtime experiment evaluate contract.json '{"preview":true,"observations":[]}'
oms runtime experiment evaluate contract.json observations.json
```

### 외부 관찰자가 있는 승인된 실행

- 과제별로 독립 계약을 사용한다. `controls.task_category`는 짧은 식별자다.
  `budget_mode`는 `equal_wall`, `equal_total`, `natural` 중 하나로 사전 등록한다.
  주 모델과 effort는 모두 고정한다. 시간, 호출 수, 토큰, 비용, 선택적인 물리 시간의 상한은
  모든 제공자를 합한 셀 단위다. `equal_total`은 상한이 있는 합산 지표가 미측정이면
  `unmeasurable`로 보류한다. 모드 이름만으로 자원 동등성을 증명할 수 없다.
  실제 하드웨어, 도구, 초기 변경, seed 정책과 검증기 버전은 같은 controls에 digest로 고정한다.
- `preview=true`는 기존 행의 해시를 확인한 후 seed와 등록 순서대로 관찰이 없는 셀만
  `missing`에 둔다. `per_cell_caps`와 계약·controls 해시를 대조한다. 이 목록은 재실행 권한을
  주지 않는다. 이미 시작한 실행은 원래 영수증과 대조하고 중단·불명확 상태는 보류로 기록한다.
- 각 셀은 원래 리비전의 새 독립 저장소와 비어 있는 전용 프로필에서 시작한다.
  이후 커밋, 원격 ref, 정답과 검증기를 대상에서 제외한다. 외부 관찰자가 셀을 소유하고
  동일한 사용자 프롬프트만 전달한다. A는 직접 네이티브 실행하며 OMS가 개입하는 wrapper나
  환경을 물려주지 않는다. `controls.require_clean_baseline=true`를 등록하고 A의 관찰 행에
  `oms_surfaces` 객체를 넣는다. `rules`, `skills`, `mcp`, `hooks`, `injection`, `wrapper`는
  각각 OMS 개입을 관측했는지 나타낸다. 모두 false여야 한다. 하나라도 true면
  `configuration_drift`, 확인하지 못한 값이 있으면 `unmeasurable`로 보류한다.
  과거 계약은 이 정책을 생략할 수 있다. 관측 자체의 신뢰성은 외부 증거로 검토한다.
- 승인한 관찰자 프로그램과 계정·작업·비용 범위가 있을 때만 실행한다. 관찰자는 시작 전에
  셀을 예약하고 호출과 자원 한도를 집행해야 한다. OMS 밖에서 A를 직접 실행한다.
  B~D에 로컬 감시가 필요하면 다음 형태로 [기존 supervisor](OMS-RUNTIME.md#trusted-local)를
  사용한다. 인자에는 비밀값을 넣지 않는다. 셀마다 새 receipt 경로와 실제 시간 상한을 지정한다.

```bash
oms runtime backend run trusted-local --worktree "$CELL" --timeout-seconds "$WALL" \
  --receipt "$RECEIPT" -- "$APPROVED_OBSERVER"
```

- 이 backend는 프로세스와 시간을 관리한다. 파일 격리, 외부 비용 제한과 전송 승인은 별도로
  보장해야 한다. 종료 후 로컬 프로세스 정리와 원격 실행 여부를 확인하고 기록을 보존한 뒤
  독립 작업 공간을 폐기한다. 실계정 실행과 해당 관찰자 검증은 **NOT_RUN**이다.
- 관찰자 입력 파일에 기존 `observations` 배열과 새 record 한 개를 `capture`로 넣고
  `oms runtime experiment evaluate contract.json capture.json`을 실행한다.
  기존 셀과 ID 충돌, 해시, 계약과 계측 형식을 검사해 새 행의 `sha256`, ID, 판정만 반환한다.
  반환한 해시와 원본 record를 묶어 관찰자 쪽에서 한 번 저장한다. 보류 판정이 나와도
  해시를 계산한 원본을 덮어쓰지 않는다. 평가기는 읽기 전용이며 승인과 예약을 소유하지 않는다.
- 미공개 평가에는 범주당 최소 10개의 새 과제를 같은 형식으로 등록한다. `phase=held_out`과
  `smoke_report_digest`가 필요하다. 사전 통과 여부와 자료 분리는 별도 점검한다.

### 관측값과 경로 비교

`metrics`는 선택적 불리언 `hidden_test_pass`, `functional_correctness`와 0 이상의
`confirmed_findings`, `false_positive_findings`, `unresolved_blockers`, `tool_calls`,
`lost_tasks`, `duplicate_work`, `time_to_progress_ms`, `time_to_useful_result_ms`,
`nested_calls`를 수용한다. 시간은 중앙값과 최근접 순위 p95를 표시한다.
각 비교의 `verified_transitions`는 양쪽 성공, 한쪽만 성공, 양쪽 실패를 센다.
두 쌍 이상이면 같은 seed의 검증 성공 차이에 기존 bootstrap 함수로 95% 구간을 붙인다.
작은 표본의 구간은 불안정하며 과제 간 일반화 근거로 쓰지 않는다.

모든 물리 호출이 루트에 연결되면 `peer_request_count`, `acknowledged_requests`,
`adopted_requests`와 `verified_adoptions`를 별도로 집계한다. 마지막 항목은 검증 결과에
연결된 채택 중 최종 검증 성공과 회귀 없음이 확인된 건수다. 인과적 기여를 보장하지 않는다.
각 영수증에 선택적으로 `successful`, `delivered`를 기록하면 모든 값이 확인된 항목만
`successful_responses`, `delivered_responses`로 집계한다. 알림과 수신은 다를 수 있다.

관찰 행에 선택적으로 `route.actual`을 넣을 수 있다. 실제 관측한 주 제공자 `provider`와
`served_model_sha256`, `version_sha256`, `effort_sha256`이 모두 필요하다.
`route_history`는 조건별로 실제 경로의 정규 해시가 같은 셀의 검증 성공률과 표본 수를
집계한다. 미측정과 보류는 제외하고 중첩 자문 횟수는 표본을 늘리지 않는다.
`route.shadow`에는 미리 계산한 대안의 `route_sha256`, `samples`, `evidence_sha256`,
`reason`을 넣을 수 있다. 이유는 `quality`, `latency`, `cost`, `independence` 또는
`insufficient_evidence`다. 마지막 경우 현재 경로를 유지한다.
평가기는 선택 차이만 표시하고 모델을 호출하거나 경로를 변경하지 않는다.

## 추가 관찰 필드

기존 계약과 관찰값은 유지한다. 선택적 수치가 없거나 `null`이면 해당 표본을
평균에서 제외한다. 미측정 비용이나 토큰을 0으로 채우지 않는다.

| 위치 | 필드와 판정 |
|---|---|
| `metrics` | `collaboration_reinstructions`는 사람 개입 중 협업을 다시 지시한 횟수다. `duplicate_executions`는 같은 요청의 중복 물리 실행 횟수다. |
| `metrics` | `runtime_overhead_ms`, `peer_submit_ms`, `peer_result_ms`는 셀별로 직접 측정한 누적 시간이다. 벽시계 차이와 구분한다. |
| `metrics.providers.<id>` | `physical_ms`는 병렬 구간도 각각 더한다. `controls.budgets.physical_ms`는 선택적 합산 상한이다. 일부 측정값만으로도 초과가 확실하면 `held` 처리한다. |
| `metrics.providers.<id>` | `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`를 항목별로 합산한다. 중첩되는 단위를 더해 전체 사용량을 추정하지 않는다. `quota_used_percent`는 제공자별로만 표시한다. |
| `metrics.peer_calls[]` | `result_used`는 결과가 판단이나 수정에 실제로 쓰였는지 기록한다. `basis`는 `verification`, `hypothesis`, `blocker`, `completion` 중 하나이며 `evidence_sha256`과 함께 제공한다. 차단 해소에는 양의 `resolved_blockers`가 필요하다. |

외부 호출의 실제 시작과 끝을 세션 시작 이후의 `second`, `finished_second`로 기록한다.
양의 길이를 갖는 구간이 다른 외부 호출과 겹치면 `concurrent_external_calls`에 한 번만 센다.
경계만 맞닿으면 제외한다. 한 건이라도 구간이나 제공자가 불확실하면 동시 호출 수는 미측정이다.
겹친 호출 전부를 판정할 수 있을 때만 `concurrent_useful_rate`를 계산한다.
같은 시각에 대기열에 들어간 사실만으로 병렬 실행을 판정하지 않는다.

`verified_task_success`는 수락, 검증 성공, 회귀 없음이 모두 충족된 경우 1이다.
검증이나 회귀 여부가 미확인이면 이 지표는 미측정으로 남는다. `result_utilization_rate`는
모든 호출의 활용 여부가 관찰된 셀에서만 계산한다. `useful_evidence_rate`는 유용하다고
표시된 호출 중 근거가 연결된 비율이다. 근거의 타당성은 원본으로 확인한다.
`*_peer_calls`는 실제 시작 시각 기준이고 `*_external_calls`는 다른 제공자만 센다.
`called`와 `applied`에는 기회 시점 이후의 서로 다른 호출이 필요하다. `result_used=false`인
호출은 `applied`의 근거가 될 수 없다. 사용 여부가 없는 과거 기록은 읽되 활용률 계산에서는 제외한다.
시작 시각이 없으면 종료 시각이 가능한 시작의 상한이다. 종료 시각도 없을 때만 세션 끝을
상한으로 쓴다. 이 상한으로 구간별 호출 수나 동시 실행 여부를 추정하지 않는다.

`after_30m_verified_task_success`와 `after_2h_verified_task_success`는 해당 시간에
도달한 작업의 최종 검증 성공률이다. 기존 `*_task_success`는 검증·회귀 여부와 별개인
작업 수락률이다. 두 조건이 모두 해당 시간에 도달한 seed만 차이 계산에 들어간다.

## 보류된 실행

`outcome: "held"`인 행도 계약의 `controls`와 예정된 `features`를 유지한다. 예를 들어
D에서 관찰기가 꺼져 있었다면 아래처럼 `record.hold`에 실측 차이를 넣은 뒤 행 전체의
해시를 계산한다. 실제 설정 원문과 계정은 저장하지 않는다.

```json
{"reason":"configuration_drift","observed_features":{"observer":false}}
```

`configuration_drift`에는 달라진 기능만 담은 `observed_features` 또는 실측 controls의
정규 JSON SHA-256인 `observed_controls_sha256`이 필요하다. 그 밖의 사유는
`interrupted`, `unmeasurable`, `budget_exceeded`만 쓴다. 기존 사유 없는 보류 행도 유효하다.
보고서는 사유만 표시하고 해당 셀을 평균, 표본 수와 쌍별 차이에서 제외한다.

## 논리 요청과 물리 호출 연결

C와 D의 `metrics.opportunities`에는 같은 기준으로 독립 관찰한 사건만 넣는다.
`controls.opportunity_criteria_sha256`으로 그 기준을 계약에 고정할 수 있다.
사건의 선택 필드 `source`는 `common`이다. D의 안내 횟수 `metrics.observer_notices`는
셀에만 표시한다. 안내, 재조회와 수신 확인은 호출이나 채택으로 집계하지 않는다.

관찰자는 실험별 비밀 키로 식별값을 가명화한다. 예를 들어 종류와 ID에 HMAC-SHA-256을
적용해 소문자 64자리로 변환한다. 키, 계정, 세션 원문, 질문과 답변을 관찰 행에 넣지 않는다.
다음 필드는 선택적이다. 해시는 기존 행 해시와 같은 정규 JSON SHA-256을 쓴다.

1. `metrics.peer_requests[]`에 루트당 영수증 하나를 기록한다. `origin`에는 가명화한
   소유 세션 `session_sha256`, 승인 세대 `grant_sha256`, 최초 요청 ID `root_sha256`을 담는다.
   영수증의 `completed`와 `retrieved`는 각각 종료와 결과 수신을 나타내는 불리언이다.
2. 행에서 `contract_digest`, `source`, `arm`, `seed`, `run_id`만 뽑은 객체를
   `cell`로 두고 배열 `[cell, origin]`을 해시한 값을 `request_sha256`으로 쓴다.
   `metrics.peer_calls[]`의 각 물리 호출에는 이 값과 고유한 `attempt_sha256`을 넣는다.
   재시도에는 기존 루트를, 새 커밋을 재검토하는 새 ID에는 새 루트를 쓴다.
3. 기회를 연결할 때 영수증과 사건에 같은 `opportunity_sha256`을 넣고 사건에
   `request_sha256`을 추가한다. 먼저 시작한 요청을 뒤에 생긴 기회에 연결할 수 없다.
   중첩 질문과 복귀까지 세 번 실행해도 기회 하나에 논리 요청 한 건만 대응한다.
4. 수신 후 판단을 내린 경우 물리 호출 한 곳에 `decision`을 둔다. 이 객체에는 같은
   `request_sha256`, `attempt_sha256`, `basis`와 `outcome`을 넣고 그 해시를 호출의
   `evidence_sha256`에 기록한다. 채택은 `adopted`와 `result_used=true`, 기각은
   `rejected`와 `result_used=false`로 기록한다. 미판정은 `decision`을 생략한다.
   `basis=verification`이면 판단에 계약의 `verifier_digest`와 실측 `verification`도
   포함한다. 평가기는 해시와 연결된 기록을 대조한다. 원본 판단의 타당성은 별도로 확인한다.

셀의 `metrics.request_decisions`는 종료·수신·판정·채택 건수를 각각 `completed`,
`retrieved`, `judged`, `adopted`로 표시한다. 판정 범위 `coverage`는 판정 수를 종료 수로,
`adoption_rate`는 채택 수를 판정 수로 나눈 값이다. 분모가 0이면 `null`이다.
연결되지 않은 과거 호출은 이 표에서 제외하고 기존 `result_utilization_rate` 계산은 유지한다.

[회귀 테스트](../crates/oms-runtime/tests/runtime_contract.rs)는 12개 모의 과제를
각각 A/B/C/D로 비교하고, 미측정 사용량, 잘못된 증거, 한도 초과, 서로 다른
계약의 관찰값 혼합을 검사한다. 테스트에 입력한 시간과 결과는 실제 모델 성능을
나타내지 않는다. 실계정 30분 및 2시간 비교는 별도 승인 전까지 **NOT_RUN**이다.

## 읽기 전용 상태 조회 후속 측정

`8b9a24afb`와 `4b1a156fa`의 Linux 개발용 빌드로 명시적 검증 바인딩이 없는 임시 저장소에서
`oms state --json`을 비교했다. 각 실행 파일을 한 번 예열한 뒤 A-B-B-A 순서로 다섯 번 반복했다.
각 조건의 10회 중앙값은 빈 커밋에서 160.71 → 115.37ms, 32KiB 파일 512개에서 208.90 → 129.93ms였다.
Git HEAD 오류 처리를 보완한 `2aaea2aa5`에서도 같은 기준 빌드와 다시 비교했다.
빈 커밋에서 168.13 → 116.84ms, 512개 파일에서 198.41 → 142.76ms였다.
별도 `strace` 측정에서 두 조건 모두 `git ls-files`가 3회에서 0회로 줄었다.
명시적 검증 바인딩이나 실행·승인에 필요한 증거를 검사할 때는 전체 조회를 유지한다.
아래의 이전 버전 측정과는 빌드와 입력이 다르다.

## 오프라인 회귀와 실행 비용

`a14a51f1a`와 변경본을 Linux 공유 호스트에서 변경 전후 각각 두 묶음씩 교차 측정했다.
Rust 1.99.1, test 프로필, 디버그 정보 제거, 빌드 작업 6개, 같은 임시 Git 입력과
모의 CLI를 사용했다. 각 표본은 새 프로세스로 검증된 바이너리를 직접 dispatch했다.
첫 실행도 OS 캐시는 비우지 않았다. 설치용 셸과 실제 모델 추론은 측정에서 제외했다.
시간은 중앙값(ms), RSS는 각 실행의 최대치 중앙값(MiB)이다. 자식 CPU는 대기해 회수한
프로세스만 포함한다. 비동기 제출과 수신은 응답 대기 시간을 제외했다.

| 동작 | 각 표본 수 | 경과 전 → 후 | CPU 전 → 후 | RSS 전 → 후 |
| --- | ---: | ---: | ---: | ---: |
| 첫 list | 2 | 59.3 → 57.0 | 58.7 → 56.8 | 24.7 → 24.2 |
| 반복 list | 22 | 58.2 → 56.2 | 58.0 → 56.0 | 24.3 → 24.2 |
| PTY에서 단일 CLI 시작과 종료 | 10 | 485.0 → 562.9 | 113.4 → 108.0 | 56.8 → 56.6 |
| UserPromptSubmit | 14 | 115.8 → 58.3 | 60.3 → 58.1 | 37.6 → 34.9 |
| 후속 프롬프트 | 22 | 93.8 → 56.5 | 59.0 → 56.1 | 37.5 → 35.3 |
| PostToolUse | 14 | 63.9 → 60.6 | 61.3 → 60.3 | 36.1 → 33.1 |
| PostToolUseFailure | 14 | 196.4 → 172.5 | 89.5 → 83.7 | 45.4 → 41.7 |
| SessionStart (resume) | 14 | 142.9 → 121.0 | 96.3 → 89.4 | 50.6 → 46.6 |
| 승인 없는 auto-status | 22 | 62.2 → 63.4 | 62.1 → 62.9 | 37.0 → 37.6 |
| 승인과 세션 조회 | 14 | 67.5 → 62.8 | 67.4 → 62.4 | 39.7 → 40.1 |
| 승인 후 관찰 끔 (PostToolUse) | 14 | 59.2 → 55.4 | 59.0 → 55.1 | 36.6 → 37.0 |
| 승인 후 관찰 켬 (PostToolUse) | 14 | 96.2 → 56.4 | 60.0 → 56.2 | 38.2 → 37.2 |
| 자문 제출 | 10 | 98.1 → 88.7 | 82.9 → 76.2 | 42.0 → 42.3 |
| 결과 수신 | 10 | 81.5 → 77.0 | 69.5 → 64.7 | 39.0 → 39.6 |
| state | 10 | 266.5 → 274.8 | 163.0 → 170.5 | 52.4 → 53.0 |
| Panel 스냅샷 | 10 | 269.9 → 266.5 | 168.3 → 164.6 | 57.6 → 57.9 |
| 완료 기록 1,024건 추가 후 Panel | 10 | 297.8 → 270.2 | 183.6 → 172.1 | 59.2 → 59.9 |
별도 `strace -f` 표본(경로당 각 2회)에서 UserPromptSubmit의 openat/read 중앙값은
394/3,540 → 388/640회, 관찰을 켠 PostToolUse는 36/3,340 → 17/432회였다.
검증 대상 전체를 해시하되 더 큰 블록으로 읽는다. 시스템 호출 수가 읽은 바이트 수를 뜻하지 않는다.
표본에서 잠금의 EAGAIN은 관측되지 않았다. 경쟁 시 안전성은 동시 예약·취소 테스트로 확인한다.

실행 파일은 108,623,712 → 108,780,160 바이트였다. 다섯 실행 파일을 한 번씩 빌드한
clean/incremental 시간은 30.07/1.56초 → 39.36/2.27초였다. 공유 호스트에서 빌드와
테스트 부하가 달랐다. PTY만 순서를 바꿔 각 20회 재측정하니 466.5 → 443.8 ms로 방향이 바뀌었다.
일부 지연·메모리·빌드 비용은 증가했다. 전체 성능 향상이나 실제 협업 품질을 입증하지 않는다.

| 회귀 범위 | 확인 경로 |
| --- | --- |
| 단일 실행, 선택적 Board, 소유권과 설치 이전 | [설치 E2E](../tests/install-lifecycle-smoke.sh), [panel](../crates/oms-command-panel/src/native_panel.rs) |
| 무호출, 복수 자문, 중첩·후속 질문, 복귀 예약, 회수·취소·복구 | [CLI 계약](../crates/oms/tests/native_entry_contract.rs), [peer 계약](../crates/oms-command-peer/tests/peer_contract.rs) |
| 압축·재개, 만료, 중복, 대량 이벤트와 실행 기록 | [observer](../crates/oms-command-hooks/src/observer.rs), [operation projection](../crates/oms-command-operations/src/peer_operations.rs) |
| MCP·Apps, ACP, A2A의 지원 경계와 오류 | [프로토콜 검증 범위](NATIVE-PROTOCOLS.md) |
| 격리, 범위와 승인, 검증 증거 변경 | [게시 계약](../crates/oms-command-landing/tests/landing_contract.rs), [실행 기록](../tests/bsd-portability-smoke.sh) |

실행 순서는 `./verify`와 `bash scripts/check.sh --affected --changed-from BASE --changed-to HEAD`를 따른다.
위 비용은 로컬 측정 기록이며 CI 통과 기준으로 쓰지 않는다.

## 같은 실패에서 출발하는 모의 비교

`source=mock`에서만 선택적으로 `matched_fixture.controls.mock_checkpoint`에 미커밋 변경,
실패 로그, 관측 가능한 대화 문맥, 남은 예산의 SHA-256을 각각 `edits_sha256`,
`failure_sha256`, `context_sha256`, `remaining_budget_sha256`으로 고정한다.
기존 시작 커밋과 트리, 검증기, 모델과 권한까지 같은 계약을 사용한다. 모델 내부 상태는 비교 대상에서 제외한다.

`comparisons.C-B.checkpoint_outcomes`는 검증 성공과 회귀 여부를 확인한 쌍만
`both`, `consultation_only`, `local_only`, `neither`로 구분한다.
C는 자문을 선택할 수 있으며 호출이 없어도 유효하다.
`verified_task_success.mean_treatment_minus_baseline`은 C만 성공한 수에서 B만 성공한 수를 빼고
유효 쌍 수로 나눈 값이다. 보류·누락은 각 셀에서 확인하고 시간, 비용과 개입도 함께 비교한다.
모의 결과로 기본 라우팅을 변경하지 않는다.
