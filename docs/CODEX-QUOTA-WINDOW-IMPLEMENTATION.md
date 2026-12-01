# Codex 5시간 quota 관측과 자동 계정 선택

**상태: DESIGN / NOT IMPLEMENTED.** 이 Draft는
[#765](https://github.com/eightmm/oh-my-setting/issues/765)의 후속 구현 계약이다.
기준 소스는 `1d81f5f87b2501da502d3c66c807fdd6b2b8f17d` (2026-12-01)이며,
이 문서로 selector·quota 저장 형식·계정 설정은 바뀌지 않는다.

목표는 자동 라우팅이 **같은 관측에서 나온, 신선하고 아직 유효한 300분 window가
정확히 100%인 Codex 계정**을 건너뛰게 하는 것이다. 명시한 provider/model/account,
기존 세션의 account binding과 resume 의미는 유지한다. 정보가 없다는 이유로 계정이
무료이거나 잔량이 충분하다고 판단하지 않는다. Weekly ranking·cooldown·health 정책은
각 기존 owner를 유지한다.

## 1. 실패한 패치와 현재 main을 구분한다

[#765의 중단 기록](https://github.com/eightmm/oh-my-setting/issues/765#issuecomment-7303121174)은
`oms/fix/codex-short-window-hold`의 `b9908ddcf111e85d826f430c4ea00f67e4fa543d`를
보존하고 새 main에서 테스트만 재사용하도록 정한다. 이 Draft는 그 branch를
재개하거나 loose-field 구현을 가져오지 않는다. 중단 기록의 세 차례 리뷰 결과를
이번 변경의 테스트 결과로 사용하지 않는다.

| 현재 소스 owner | 확인한 동작 | 남은 변경 |
|---|---|---|
| [metrics.rs](../crates/oms-panel-core/src/metrics.rs): `codex_readings`, `collect_local_with_sources`, `account_status` | Short `used`를 `percent()`로 반올림한다. Ambient row는 loose `five_hour_*`를 쓰며 account row는 short window를 내보내지 않는다 | Raw 소수값과 같은 event의 provenance를 보존한 원자적 window를 두 projection에 제공 |
| [routing.rs](../crates/oms-panel-core/src/routing.rs): `account_readings`, `Accounts::select_ranked`, `rank` | Weekly reading을 account에 빌려주고 weekly cap으로 후보를 거른다 | Window는 전체로만 전달; registered/ambient 자동 후보에 같은 full predicate 적용 |
| [orchestrator.rs](../crates/oms-command-panel/src/orchestrator.rs): `project_bound_codex_quota` | Bound account의 weekly와 ambient short를 별도로 검증하며 legacy loose-field fallback이 있다 | Home 증거와 일치한 원자적 window만 복사; weekly 시각으로 short provenance를 복구하지 않음 |
| [providers.rs](../crates/oms-command-peer/src/providers.rs): `quota`, `account_environment`, `select_account_adaptive` | Launch에서 별도 parser로 weekly만 읽고 이미 선택된 account를 먼저 bind할 수 있다 | 실제 launch 직전 자동 선택도 fresh full 여부 재검증; pin/resume와 구분 |

현재 main에는 `providers/quota.rs`나 `metrics::insert_five_hour`가 없다. 아래의 새
타입·helper 이름은 제안이다. 단순히 `used >= 100` 조건을 한 selector에 추가해서는
rounding·provenance·launch 재선택 문제를 해결하지 못한다.

## 2. 하나의 관측값을 전달한다

공유 타입 `ObservedFiveHour`와 순수 predicate는 기존 의존 방향에 맞춰
`oms-command-peer::providers` 아래에 둔다. Panel-core는 이미 Peer에 의존한다.
Peer에서 Panel-core를 참조하거나 새 공통 routing crate를 만들지 않는다.
구체적 Rust/JSON 변환 이름은 구현 시 결정하되, 다음 계약은 함께 적용한다.

```json
{
  "five_hour": {
    "used": 99.5,
    "resets_at": 2000001800.0,
    "observed_at": 2000000000.0,
    "source": "session log"
  }
}
```

- `used`, `resets_at`, `observed_at`, `source`는 **같은 rate-limit event**에서 만든다.
  숫자는 finite이며 `used`는 0–100이다. UI 반올림은 표시 단계에만 둔다.
- `source`는 이 구현에서 검증한 Codex session-log adapter만 발급한다. 단순히
  임의의 nonempty 문자열이 있다는 이유로 관측을 인정하지 않는다.
- JSON의 누락·null·잘못된 타입·부분 객체는 `None`이다. Row의 `observed_at`,
  `timestamp`, `source`, weekly window 또는 이전 rollout에서 빠진 필드를 빌리지 않는다.
- 최신 rate-limit event에 timestamp가 없으면 short 관측은 미확인으로 남긴다.
  Weekly를 위해 older rollout을 읽어도 그 시각을 최신 short에 붙이지 않는다.
- Copy/lending/projection은 `five_hour` 객체 전체를 복사하거나 제거한다. 다른
  관측과 field별 merge를 하지 않는다. Consumer는 객체에서 읽은 부분값을
  불변 타입으로 한 번 검증하며, 별도의 per-field fallback은 갖지 않는다.
- Home/계정 identity는 기존 `CodexQuotaSources`와 private-home 검증을 유지한다.
  직렬화된 `source`나 UI의 account label만으로 새로운 identity 증거를 만들지 않는다.

### 신선한 full window 판정 제안

`full_five_hour(window, now)`는 다음을 모두 만족할 때만 true다.

1. 완전한 `ObservedFiveHour`이며 `used == 100.0`이다. `99`, `99.5`, `99.99`는 false다.
2. `now`와 `observed_at`이 finite이고 음수가 아니며 `observed_at <= now`다.
3. `now - observed_at <= 600초`다. 기존 panel의 `READING_FRESH_SECONDS`와 같은
   freshness 기준을 사용하자는 제안이며, 이 상수를 공유 owner로 이동해 복제하지 않는다.
   Weekly의 7일 허용 시간을 short-window freshness에 적용하지 않는다.
4. `now < resets_at <= now + 18,000초`이며, reset이 해당 observation으로부터도
   18,000초를 넘지 않는다. Expired·비정상적으로 먼 reset은 hold 근거가 아니다.

두 selector는 같은 정밀도의 epoch seconds를 한 번 읽어 predicate에 전달한다.
현재 초 단위 clock에 맞추려고 observation을 반올림하거나 미래 시각을 임의로
허용하지 않는다. 기존 health/cooldown의 정수 clock은 그 계약을 유지한다.
이 freshness·clock 변경은 구현 PR에서 경계 fixture와 함께 리뷰해야 한다.

False는 **full임을 입증하지 못함**이다. Weekly quota의 unknown bucket, account
home의 권한 검사, model entitlement, 실제 provider 오류 처리는 그대로 적용한다.

## 3. Producer와 selector를 연결하는 순서

| Packet | 변경 | 수락 조건 |
|---|---|---|
| QW-01 | 공유 observation 타입·predicate와 동일 corpus를 추가 | Decimal precision, null/source/time 경계가 두 JSON adapter에서 동일함; dependency cycle 없음 |
| QW-02 | `codex_readings`에서 raw 300분 event를 정규화하고 ambient/account row에 원자적 window를 제공 | Weekly와 short의 provenance가 분리됨; newest untimestamped event가 older time으로 신선해지지 않음 |
| QW-03 | `account_readings`와 bound projection에서 whole-object copy 연결 | Account 자체 window가 있으면 unrelated ambient로 덮지 않음; 일치한 home의 lending만 허용; 다른 계정의 window는 전이되지 않음 |
| QW-04 | Panel ranking과 launch 재선택을 같은 predicate에 연결 | Automatic route만 hold; 선정 이후 quota가 full로 바뀌어도 실행 직전 재평가; 재평가로 user pin/resume를 바꾸지 않음 |
| QW-05 | End-to-end fixture와 호환성 정리 | 아래 matrix 통과; legacy 표시값이 admission 권한으로 재진입하지 않음; 필요한 gate 결과를 exact SHA에 연결 |

QW-01–03을 먼저 합쳐 selector를 그대로 두는 migration은 가능하다. 단, QW-04는
ranking과 launch를 함께 변경한다. 한쪽만 작동하는 상태로 #765를 닫지 않는다.

### Account 선택에서 유지할 경계

- 자동 ranked account는 launch 직전에 현재 home에서 다시 읽는다. 앞서 고른
  `route.account`가 있다는 이유만으로 `account_environment`의 early bind가
  fresh-full 검사를 건너뛰지 않아야 한다.
- `explicit_target`, 명시적 provider/model, `account_pinned`는 기존 의도를 유지한다.
  명시한 계정을 hold 때문에 다른 계정으로 조용히 바꾸지 않는다.
- `OMS_RESUME_SESSION` 또는 이미 고정된 isolated home은 세션 identity다.
  Quota를 이유로 다른 계정에서 resume하지 않는다. 명시적 경로는 기존 provider의
  결과·오류를 반환하고, 자동 작업은 새 eligible 계정이 없으면 기존 no-eligible 오류를 낸다.
- Ambient-only Codex도 같은 predicate를 사용한다. 다른 provider가 없다고 확인된
  full 계정을 자동 실행하지 않는다. Claude/Pi/AGY의 quota 정책은 변경하지 않는다.
- 기존 `Account`의 새 필드는 모든 struct literal과 panel parity fixture에 반영한다.
  Persisted provider-account configuration schema나 CLI target 문법은 바꾸지 않는다.

## 4. 회귀 matrix와 증거

가까운 fixture를 확장한다. 새 mock framework나 실제 provider 호출은 필요하지 않다.

| Case | 기대 결과 | 기존 fixture owner |
|---|---|---|
| Fresh 100, 99, 99.5, 99.99 | 정확히 100만 자동 hold | Peer `providers.rs`의 adaptive ranking tests + 공유 predicate |
| Null/missing field, 다른 source, stale/미래 observation | Full 미입증; weekly provenance fallback 없음 | Panel-core `metrics.rs`, `routing.rs` unit tests |
| Reset이 now와 같음, 과거, 18,000초 초과, 관측보다 비정상적으로 멂 | Hold하지 않음; 경계값을 명시 | 공유 predicate |
| 새 weekly/오래된 short, 최신 untimestamped/이전 timestamped rollout | Short를 fresh로 승격하지 않음 | `codex_readings_discovers_older_created_active_session_and_keeps_short_window` 확장 |
| Provider lending + account 자체 stale/partial window | 임의 field 결합 없음; 정책에 따라 전체 관측 보존 또는 전체 교체 | `account_readings` 및 account ranking tests |
| Bound alias/home 불일치, malformed short, legacy loose fields만 존재 | 다른 계정의 hold 근거로 사용하지 않음 | Panel `bound_codex_quota_uses_only_proved_short_windows` 확장 |
| Ranking 후 launch 전에 selected account가 full로 전환 | 자동 launch는 다음 eligible account; 실제 bound account가 receipt에 반영됨 | Peer `peer_contract.rs` 계정 fixture + panel parity |
| 명시적 provider/model/account, resume, isolated home | 의도한 identity 보존; quota만으로 silent reroute 없음 | Peer account/environment tests |
| 전 계정 full 또는 quota 미확인 | 전자는 no-eligible; 후자는 기존 unknown ranking 유지, 잔량 보장 없음 | 두 selector의 공통 corpus |

`cargo +1.99.1 test --locked -p oms-command-peer --lib`,
`cargo +1.99.1 test --locked -p oms-panel-core --lib`와 해당 panel/peer contract test를
먼저 실행한다. 실제 변경 파일의 affected check, required root `./verify`, hosted CI와
독립 리뷰가 완료돼야 runtime 구현 완료로 기록한다. 이 문서의 matrix는 **계획한 테스트**이며
실행 결과가 아니다. Draft 작성 환경에는 Cargo/Rust 1.99.1이 없어 runtime 검증을
수행하지 않았다. 문서 reference 검사 결과는 이 Draft PR의 Verification에 별도 남긴다.

## 5. 호환성과 종료 기준

Legacy loose fields는 필요한 표시 consumer를 위해 한시적으로 남길 수 있으나,
새 원자적 observation에서 파생한 표시값이어야 한다. Routing predicate는 언제나
새 객체만 읽는다. Old cache·legacy report는 hold 미입증이며, row-level provenance로
새 observation을 합성하지 않는다. Rollback은 이전 reader가 새 필드를 무시하는 범위로
설계하고 source log·provider 설정·계정 credential을 재작성하지 않는다.

#765는 네 producer/복사 경로와 두 selector가 같은 관측 의미를 쓰고, launch-time
변경·명시적 요청·모든 provenance 반례가 통과했을 때 닫는다. 이 설계 Draft의 병합,
UI에서 100%가 보이는 것, 또는 weekly routing 성공만으로 종료하지 않는다.
