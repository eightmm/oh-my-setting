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
   확인할 수 있다. 프롬프트에는 일반 개발 요청만 넣는다. 관찰자는 사용한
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

`verified_task_success`는 수락, 검증 성공, 회귀 없음이 모두 충족된 경우 1이다.
검증이나 회귀 여부가 미확인이면 이 지표는 미측정으로 남는다. `result_utilization_rate`는
모든 호출의 활용 여부가 관찰된 셀에서만 계산한다. `useful_evidence_rate`는 유용하다고
표시된 호출 중 근거가 연결된 비율이다. 근거의 타당성은 원본으로 확인한다.
`*_peer_calls`는 실제 시작 시각 기준이고 `*_external_calls`는 다른 제공자만 센다.
`called`와 `applied`에는 기회 시점 이후의 서로 다른 호출이 필요하다. `result_used=false`인
호출은 `applied`의 근거가 될 수 없다. 사용 여부가 없는 과거 기록은 읽되 활용률 계산에서는 제외한다.

`after_30m_verified_task_success`와 `after_2h_verified_task_success`는 해당 시간에
도달한 작업의 최종 검증 성공률이다. 기존 `*_task_success`는 검증·회귀 여부와 별개인
작업 수락률이다. 두 조건이 모두 해당 시간에 도달한 seed만 차이 계산에 들어간다.

[회귀 테스트](../crates/oms-runtime/tests/runtime_contract.rs)는 네 가지 모의 과제를
각각 A/B/C/D로 비교하고, 미측정 사용량, 잘못된 증거, 한도 초과, 서로 다른
계약의 관찰값 혼합을 검사한다. 테스트에 입력한 시간과 결과는 실제 모델 성능을
나타내지 않는다. 실계정 30분 및 2시간 비교는 별도 승인 전까지 **NOT_RUN**이다.
