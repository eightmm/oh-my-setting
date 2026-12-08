# Autopilot delivery recovery implementation

상태: **설계 Draft — 실행 코드나 설치 동작을 추가하지 않는다.**
2026-12-03의 main `53ee3b57e38e89b636c37276bd0eec8c776fb1cd`를 기준으로
[#752](https://github.com/eightmm/oh-my-setting/issues/752)와
[#767](https://github.com/eightmm/oh-my-setting/issues/767)의 남은 범위를 나눈다.
Draft PR 작성 권한과 실제 PR merge·설치·예약 실행의 권한은 별개다.
이번 갱신은 source와 기존 fixture 정의를 조사한 결과이며 runtime/live 검증 결과가 아니다.
[#849](https://github.com/eightmm/oh-my-setting/pull/849)의 seeded Plan repair는 병합됐지만
candidate semantic review나 아래 delivery 복구까지 구현한 변경은 아니다.
landing의 DL-01/DL-02 근거는 그 뒤 #854가 병합된 main `c187ea0c9`에서 다시 확인했고, 해당 line은 그 SHA 기준이다.

## 1. 이미 구현된 경계

| 근거 | 재사용할 동작 | 남은 일 |
|---|---|---|
| [#764](https://github.com/eightmm/oh-my-setting/pull/764), [delivery.rs](../crates/oms-command-landing/src/delivery.rs) | 명시적 `land --merge`에서 draft를 ready로 전환; 전후 identity와 CI 확인 | autopilot의 frozen merge intent와 연결 |
| [#772](https://github.com/eightmm/oh-my-setting/pull/772), `validate_expected_head` | local·remote·PR head가 같은 full SHA일 때 기존 PR만 merge; branch update/push/create/delete 없음 | 인계 후 재시작과 merge 결과 판별 |
| [#773](https://github.com/eightmm/oh-my-setting/pull/773), `recorded_merge` | 같은 request의 private `passed` + `MERGED` receipt를 idle lock 아래 확인해 저장된 성공 반환 | merge 후 receipt 저장 전 crash는 이 빠른 경로의 증거가 부족함 |
| [#831](https://github.com/eightmm/oh-my-setting/pull/831), [#845](https://github.com/eightmm/oh-my-setting/pull/845) | sibling 대기 중 PR·HEAD·CI 보존, 기존 PR identity 고정 | outer receipt에서 같은 delivery를 재개 |
| [#847](https://github.com/eightmm/oh-my-setting/pull/847), [reconcile.rs](../crates/oms-command-landing/src/reconcile.rs) | saved receipt, 정확한 PR head, target reachability, 동일 tree, full CI 관측; 일부 publish-only `running` receipt 수용 | merge dispatch가 기록된 중간 receipt 판별과 typed consumer 필요 |
| [#854](https://github.com/eightmm/oh-my-setting/pull/854)(병합, main `c187ea0c9`), `verified_request_shape` | `--existing-pr N`으로 고정된 request stamp를 `pr_number`와 함께 인식 | push 기록 요구와 `running + merge.requested` 제외는 유지되므로 DL-01 receipt shape 필요 |
| [review.rs](../crates/oms-command-landing/src/review.rs), `prepare`/`execute` | create-only Draft intent와 동일 intent의 publish 관측·재개 | outer receipt가 이미 만든 intent를 정확히 연결해야 함 |
| [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs) | acceptance/review 뒤 draft prepare/publish, 이후 `done`; `live()`는 frozen base 일치를 먼저 요구 | prepare/publish 결과 binding, base 이동 뒤 결과 관측·복구 |
| [delivery.rs](../crates/oms-command-landing/src/delivery.rs), `land_pr` | merge 후 proof 부족 시 `merge-commit-pending-ci` 또는 `full-ci-required` 기록 | 보류 설치를 다음 유지보수에서 정확한 SHA로 재시도 |

#752 최초 본문의 “draft를 ready로 만들지 못함”은 이미 해결됐다.
`--draft-pr`와 gate 통과만으로 merge를 허용한다는 초기 제안은 채택하지 않는다.
Draft 생성과 merge 권한을 구분하는 현재 계약을 유지한다.

완료 범위는 다음 세 단계로 구분한다. 설치를 모든 프로젝트의 선행 조건으로 만들지 않는다.

| 순서 | 완료 대상 | 이 문서와의 관계 |
|---|---|---|
| M1 | candidate 독립 review → bounded repair → fresh review → 승인된 local landing → 기존 전체 변경 최종 review → fresh acceptance | [#778 candidate 명세](https://github.com/eightmm/oh-my-setting/pull/778)가 우선; 이 문서는 그 gate를 대체하지 않음 |
| M2 | 동일 publication 재개 → 명시적 권한이 있는 exact-head GitHub merge → 중단 후 결과 확정 | DL-00 → DL-01 → DL-02 |
| M3 | OMS 자체의 merged-but-not-installed 상태 회수 | DL-03 → DL-04; 일반 프로젝트 배포 기능과 구분 |

## 2. 기존 중단 지점 보존

`oms/fix/autopilot-draft-land`는 세 번째 독립 gate 실패 뒤 local/unpublished로
중단되었다. [마지막 리뷰 기록](https://github.com/eightmm/oh-my-setting/issues/752#issuecomment-7308384870)은
fresh design을 요구한다. 이 문서는 그 branch를 재시도하거나 네 번째 gate를 여는 변경이 아니다.
새 구현은 기존 patch를 확보해 비교하되, 미해결 지점을 현재 main에서 각각 확인한다.
확인하지 못한 로컬 branch를 복원했다고 주장하지 않는다.

`oms/fix/retry-deferred-install`의 최신 상태는
[#767 round 4 기록](https://github.com/eightmm/oh-my-setting/issues/767#issuecomment-7317479101)의
`b53f7e4e2`에서 parked다. 세 번 실패 시 중단하는 기준을 이미 넘었으며,
이 문서 갱신은 branch 재개나 다음 gate 실행 권한을 부여하지 않는다.
기록에 따르면 그 미병합 branch에서는 다음 세 항목이 수정됐다.

- `pending-install.record`가 `.json` receipt scan 밖에 있고 `land notes` 회귀가 추가됐다.
- `retry_pending_install`의 error 경로는 interrupted flag가 설정되면 130을 보존한다.
- merge 뒤 pending 기록은 best effort이며 실패하면 retry 유실을 stderr로 알린다.

남은 blocker는 성공·없음으로 처리하는 경로의 cancellation, subdirectory `--repo`의
canonical Git root 결속, 병렬 fixture의 executable 작성 중 `ETXTBSY`다.
이는 issue의 review 기록이며 이 문서가 해당 로컬 branch를 직접 실행한 결과는 아니다.
`RetryFixture`와 deferred retry 구현은 main에 아직 없으므로 이미 출시된 동작으로
취급하지 않는다. 아래 DL-00–04는 현재 구현과 그 기록을 대조할 작업 단위다.

## 3. DL-00: 준비·게시된 publication의 영속 결속과 재개

**첫 delivery 코드 PR은 이 단위로 한정한다.** 자동 merge나 설치 retry를 함께 넣지 않는다.
owner는 autonomy의 [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs)와
landing의 [review.rs](../crates/oms-command-landing/src/review.rs)다.
typed 연결은 기존 autonomy [services.rs](../crates/oms-command-autonomy/src/services.rs)와
native [services_control.rs](../crates/oms/src/services_control.rs)를 통해 제공한다.
landing producer가 intent 파일과 원격 publication을 검증하고, outer receipt는 그 결과를 소비한다.

### 현재 끊기는 지점

기준 source의 `receipt.rs` 3080–3143은 `publishing`을 저장한 뒤 prepare 응답의
`intent: ...`를 로컬 변수로만 보관하고 publish를 호출하며, 마지막에 `done`을 저장한다.
2859–2864의 재진입은 `publishing → approved → driving`으로 되감는다.
`review.rs`의 prepare는 기존 remote branch(858–860)와 기존 intent/sidecar(934–939)를
의도적으로 거부한다. 따라서 prepare 또는 publish 뒤 crash는 같은 create-only 작업을
다시 시도하는 경로로 들어갈 수 있다. 기존 publish의 동일 intent 재개 기능을 연결해야 한다.
위 line 번호는 기준 SHA의 탐색 안내이며 구현 시 함수와 호출자를 다시 확인한다.

### 불변 binding과 관측

provider/worker를 다시 실행하기 전에 publication 경계를 구분할 수 있어야 한다.
owner, proposal digest, execution repository, spec digest, base ref/SHA, head/tree,
verifier 계약과 review evidence, destination, remote, source branch를 먼저 고정한다.
prepared intent의 immutable digest/identity와 반환된 PR number/URL은 검증 후 같은 owner에
한 번만 결속한다. intent 파일명이나 출력 문자열만으로 권한을 인정하지 않는다.
기존 publication intent의 불변 필드·viewer·검증된 title/body도 producer가 계속 확인한다.

prepare 호출 전 **준비 요청의 durable binding**을 저장한다. prepare가 파일을 만들고 응답을
돌려주기 전, 또는 outer receipt가 결과를 저장하기 전에 종료되는 경우까지 회수해야 한다.
구체 API는 구현 PR에서 고정하되, producer가 같은 요청의 deterministic identity와 저장된
intent를 검증해 관측할 수 있어야 한다. “파일이 있으므로 prepare 성공”으로 바꾸거나,
일치 여부를 모르는 기존 intent를 새 owner가 가져오는 방식은 금지한다.
아직 dispatch가 없다는 증거와 결과를 모르는 dispatch를 구분한다. 후자는 먼저 관측한다.

outer receipt 갱신은 기존 owner/receipt digest의 CAS를 사용하고 producer의 private,
bounded, no-follow read 및 publication lock을 재사용한다. 경합한 controller는 같은 intent를
교체하거나 새 branch/PR을 만들지 못한다. immutable binding과 mutable observation을 분리한다.
legacy receipt의 `publishing`만으로 완료나 재실행 권한을 추정하지 않는다. 충분한 결속을
복원할 수 없으면 이름 있는 unknown/park로 보존하며 무조건 prepare를 재호출하지 않는다.

| 재진입 시 확인한 상태 | 허용되는 후속 |
|---|---|
| 아직 준비되지 않았고 dispatch 없음이 확인됨 | 동일 frozen 요청의 prepare |
| 정확한 prepared intent가 확인됨 | 그 intent의 기존 publish 경로; prepare 반복 없음 |
| publish 호출 결과가 불명확함 | producer가 같은 intent·remote branch·PR을 먼저 관측 |
| 같은 publication의 완료가 확인됨 | outer receipt에 완료 반영; worker/review/PR create 반복 없음 |
| identity 변경·모호한 후보·증거 누락 | refuse 또는 unknown park; 새 owner/HEAD로 우회하지 않음 |

위 상태명은 제안하는 내부 결과이며 현재 CLI/API 명칭이 아니다.
publication 재개가 이미 완료한 worker나 semantic review를 반복해서는 안 된다.
기존 publish가 요구하는 fresh verifier와 snapshot 검사는 유지한다. 새로운 코드나 검증 계약을
발견하면 기존 PASS를 전용하지 않고 execution 쪽의 명시적 재검토 경로로 돌린다.

### DL-00 완료 fixture

canonical autonomy receipt/reentry fixture와 landing publication fixture를 확장한다.
`receipt.rs`의 현재 publishing 재진입 fixture는 단계 전이만 확인하므로 실제 intent를 넣는다.

- prepare 파일 생성 직후 응답 전, 응답 후 outer bind 전 두 지점에서 종료하고 동일 intent 회수.
- push/PR 생성 후 producer 결과 저장 전, publish 완료 후 outer `done` 저장 전에서 종료 후 관측.
- 각 재시작에서 worker/review 추가 호출 0, 동일 publication의 remote PR create 총 1.
- owner/proposal/spec/base/head/tree/verifier/destination/branch/intent/PR 각각 변조 시 거절.
- 중복 wake·controller 경쟁·기존 intent 충돌·remote unknown에서 임의 재발행 없음.
- legacy local-only/publish-only와 `--draft-pr`의 기존 권한을 유지하고 merge/install 호출 0.

## 4. DL-01: 정확한 publication의 읽기 전용 판별

소유 crate는 `oms-command-landing`이다. 기존 `land reconcile` 관측 코어를
typed service로 노출하거나 기존 호출을 재사용한다. autonomy가 receipt 디렉터리,
GitHub 응답, install state를 직접 해석하는 두 번째 구현을 만들지 않는다.

입력은 저장된 `(repository, remote, target, head_branch, expected_head, PR number,
publication intent digest, land request)`다. publication 이후 identity는 바뀌지 않는다.
외부 응답의 branch 이름이나 URL을 명령 또는 새 권한으로 취급하지 않는다.

| 제안하는 typed 결과 | 의미 | 다음 동작 |
|---|---|---|
| `open-at-reviewed-head` | 기존 PR과 local/remote head가 frozen identity에 일치하고 그 head의 full PR CI가 성공 | DL-02의 명시적 intent로 한 번의 pinned land dispatch |
| `merged-verified` | receipt, 원격 PR, reviewed head/tree, target 포함 관계, 필요한 CI가 검증됨 | 같은 delivery 완료 기록; 재merge 없음 |
| `pending` | CI 진행 중, dispatch 뒤 PR이 아직 OPEN, 또는 아직 불충분한 관측 | 기존 bounded wait/resume; 새 publication 없음 |
| `unknown` | network 오류, 필요한 object/receipt 부재, 호출 결과 미확인, 완료된 PR CI가 full이 아님(`ci-not-full`) | 이름 있는 park; 성공이나 재시도로 추정하지 않음 |
| `identity-changed` | PR head/branch/target/destination 또는 frozen intent 불일치 | refuse; 새 검토·권한 없이 head 변경 없음 |

현재 `land reconcile`의 JSON verdict는 `verified`, `superseded`, `refused`,
`unverified`다. 위 이름은 새 typed 계약 제안이며 현재 API라고 주장하지 않는다.
`recorded_merge`는 **같은 완료 request의 saved success replay**다.
receipt가 없거나 `running`만 남은 모든 crash를 해결하는 일반 원격 복구가 아니다.
main `c187ea0c9`(#854 병합 후)의 `delivery.rs` 1940–1951은 `merge.state=requested`를
저장한 뒤 `gh pr merge`를 호출한다. `reconcile.rs` 316–343의 `published_running`은 `merge`
필드가 없고 CI pending이며 `push.moved=1`인 형태만 허용하고, 모든 비-superseded receipt에
`push.rc=0`, `push.head_branch`, `push.base`(`recorded_base`)를 요구한다. #854는 pinned
request stamp를 인식하도록 했지만 이 두 검사는 그대로다. #847과 #854 모두 이 복구의 완료가 아니다.

**이미 게시된 branch의 exact-head receipt.** autopilot의 merge는 DL-00이 게시한 branch를
`--expected-head`로 land하므로 remote head가 이미 그 SHA다. `delivery.rs` 1517은 이때
push를 건너뛰어 초기값 `push.rc=pending`(2699)이 남고 `push.base`와 `push.moved`가 없다.
merge 직후 crash하면 `running + merge.requested + push.rc=pending` receipt가 남으며 현재
reconciler는 이를 `receipt-identity-mismatch`로 거절한다. DL-01은 다음을 **모두** 만족할 때만
이 shape를 받아들이고, 그 외의 push 누락·실패·`moved` 없는 pending은 계속 거절한다.

- request stamp가 `Pinned(N)` shape이고 `pr_number=N`, 저장된 `expected_head`가 reviewed head와 같다.
- `push`는 정확히 `{rc: "pending"}`이다(`moved`·`base`·숫자 rc 없음). push 시도 흔적이 있으면 기존 규칙.
- base 증거는 `push.base` 대신 `gate.rc=0`인 `gate.base`(full hex)에서 얻는다.
- state가 `awaiting-merge`/`passed`이거나, `finished_at` 없는 `running`이며 `merge.state=requested`와
  `merge.method`가 있다. `running`인데 `merge`가 없거나 `not-requested`면 `pending`/`unknown`이다.
- 원격 PR이 같은 number·`headRefOid=expected_head`·head branch·target이고, 이후 기존 MERGED,
  merge commit target 포함, 동일 tree, full PR CI 검사를 그대로 통과한다.

`merge.requested`는 merge 발생의 증거가 아니라 dispatch 기록일 뿐이다. 원격 MERGED가 확인되지
않으면 `pending`(PR OPEN, bounded 재관측) 또는 `unknown`(그 밖)이며 재merge하지 않는다.
“PR가 merged이므로 성공”이라는 receipt 없는 경로는 추가하지 않는다.

**merge CI 정책.** `land --pr --merge`는 exact-head PR CI가 성공하면 scope와 무관하게 merge한다.
`observe_pr_ci`는 `ci::successful_scope`로 scope를 정하며, 이는 `full_scope`가 full을 인정하지 않으면
`unknown`(affected 등)을 돌려주고 merge는 진행된다(full이 아니면 `update.reason=full-ci-required`).
반면 reconciler는 `ci::reconciled_pr`가 `.github/workflows/test.yml`의 `pull_request` run과 그 jobs에
`full_scope == "full"`을 요구할 때만 `verified`다. 같은 head의 PR CI는 merge 뒤 자동으로 다시 돌
근거가 없으므로(추론; 확인하지 않음) affected-only로 merge된 delivery는 재시작 후 검증되지 않은 채 남는다.
따라서 DL-01 관측은 dispatch 전 PR CI를 셋으로 구분한다: 진행 중이면 `pending`, full 성공이면
`open-at-reviewed-head`, 완료됐지만 full이 아니면 `unknown`(`ci-not-full`)이다. 마지막 경우는 대기로
풀리지 않으므로 새 CI 실행 권한이나 owner 결정 없이 dispatch하지 않는다. full 증거의 durable 기록과
dispatch 조건은 DL-02 3단계가 소유한다. land 자체의 affected 기준은 바꾸지 않는다(수동 land 호환).
dispatch 뒤 재관측에서 `pr-ci-pending`은 bounded wait, 그 뒤에도 full 증거가 없으면 `done`으로 만들지 않고
`unknown`(`merged-ci-unverified`) park로 남긴다.

검증은 [landing_contract.rs](../crates/oms-command-landing/tests/landing_contract.rs)의
reconcile/expected-head fixture(#854의 pinned reconcile fixture 포함)를 확장한다. merge 직후 종료,
saved success replay, unrelated target advance, force rewrite, 다른 PR number, head 교체, CI 대기/실패,
remote 오류를 구분한다. 관측 경로의 write/merge 호출 수는 0이어야 한다.
**필수 fixture:** remote branch가 이미 exact head로 push된 상태에서 `--existing-pr N --expected-head`
land를 시작해 push 0회를 확인하고, `merge.requested` 저장과 `gh pr merge` 호출 직후 종료시킨다.
재시작한 reconciler는 (a) PR MERGED + full PR CI면 `verified`, (b) affected-only CI면 `verified`가
아님, (c) PR OPEN이면 제안 typed 결과 `pending`(현재 verdict는 `refused`/`pr-not-merged`), (d) `pr_number`/`expected_head`/`push` 변조나 unpinned stamp면 refuse를
반환하고 merge 재호출은 0이다.

## 5. DL-02: autopilot delivery intent와 복구

소유자는 [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs)와
[services.rs](../crates/oms-command-autonomy/src/services.rs)의 기존 outer receipt다.
새 scheduler나 별도 task ledger를 만들지 않는다.

### 권한과 호환성

새 `autopilot --land` opt-in을 도입한다면 frozen contract에 `land`를 저장하고,
`draft_pr=true`, `review_mode=gate`, published head에 바인딩된 PASS를 모두 요구한다.
옵션이 없거나 legacy receipt에 필드가 없으면 기존 `draft_pr`와 `review_mode`를 그대로
보존한다. `draft_pr=false`는 local-only로 remote write 0, `draft_pr=true`는 publish-only로
merge 0이다. 새 merge opt-in 없이 publication을 켜거나 review mode를 승격하지 않는다.
stage 이름, 모델 문장, replay, tick 호출은 merge 권한을 만들지 않는다.
새 필드의 validation, canonical contract digest, options-match, continuation builder를
같은 변경에서 갱신하고 지원하지 않는 조합은 실행 전에 거부한다.

DL-00이 준비 전부터 고정한 binding에 검증된 PR identity와 land request를 연결한다.
owner·proposal digest·acceptance verifier·review evidence·spec digest·branch·base·head·tree·
PR identity·intent digest가 모두 같은 publication에 속해야 한다.
mutable observation/attempt와 immutable binding을 논리적으로 분리하고,
CAS는 기존 receipt digest와 owner를 확인한다. 실제 wire 이름과 schema는 구현 PR에서
고정하며 legacy fixture를 함께 갱신한다.

### 실행 및 재진입

1. `run`, `reenter`, `decide`, tick resume 모두 기존 owner, claim, proposal-digest,
   approval, options-match 검사를 거친다. landing stage 조기 반환으로 우회하지 않는다.
2. `draft_pr=false`면 기존 local completion으로 끝낸다. `draft_pr=true`일 때만 DL-00으로
   진행한다. 미확인 dispatch 또는 기존 intent는 먼저 관측·재개하고 완료 publication만 DL-01로 넘긴다.
3. frozen merge opt-in과 exact head의 열린 PR 확인 후 durable dispatch intent를 먼저 저장한다.
   dispatch 전 DL-01이 같은 PR number·exact head의 full PR CI 성공(`open-at-reviewed-head`)을 관측해야 하며,
   그 run id/attempt를 dispatch intent에 함께 기록한다. affected-only 성공에서는 dispatch하지 않는다.
   호출은 기존 land 경로만 사용하며 binding의 값을 모두 넘긴다:
   `land --pr --merge --head-branch BRANCH --existing-pr NUMBER --expected-head SHA --no-update`.
   `--existing-pr`가 없으면 `open_pr`(main `c187ea0c9`의 `delivery.rs` 1102)가 branch·target으로
   열린 PR을 다시 찾으므로, 같은 SHA로 교체된 다른 PR도 head 검사를 통과한다. frozen PR number를
   넘기면 그 PR만 `pr view`로 확인하고 #854가 인식하는 pinned request stamp가 생긴다.
   merge-only 권한에는 `--no-update`가 필수다. 없으면 성공한 merge 뒤 `after_land`(같은 파일 2051–2065)가
   OMS 자체 update를 실행할 수 있다. 설치는 DL-03/04의 별도 권한이다.
   `--ci-full`은 PR 모드와 `--no-update`에서 거절되므로 full CI 요구는 위 dispatch 전 관측으로 지킨다.
4. 결과 기록 전 crash는 unknown dispatch를 재관측한다. `merged-verified`이면 완료하고,
   불명확하면 park한다. 무조건 재호출하지 않는다.
5. `done`은 `draft_pr=false`인 local-only 완료, `draft_pr=true`이고 merge opt-in이 없는
   publish-only 완료, 제안하는 `land=true`의 delivery 증명 완료를 구분한다.
   merge 미확인 상태를 `done`으로 만든 뒤 tick 재발견을 기대하지 않는다.

`live()`의 immutable identity 검증과 새 작업 실행 가능 검증을 분리한다.
현재 `status`는 receipt를 반환하되 `adaptive::decision`의 `live()` 실패를
`next_action.status=unavailable`로 표시한다(`receipt.rs` 2314–2325).
조회 전체가 실패한다고 기술하지 않는다. 반면 `run`은 `done` 처리 전에 `live()`를
호출하고, decision 역시 frozen base를 요구하므로 base 이동 뒤 continuation은 막힌다.
binding이 검증된 publication의 status/decision/handoff 관측은 base 이동 뒤에도 가능해야 한다.
이를 모든 parked/done stage의 base 예외로 구현하지 않는다. 새 실행은 기존 base/head
fence를 지키며, 자동 target merge로 풀지 않는다. 완료 receipt의 읽기는 역사적 결과를
반환하지만 새 merge·설치·승인을 발행하지 않는다.

reenter는 proposal을 재적용하지 않고 필요한 fresh approval 기록을 보존한다.
`land-failed` 결정은 `contract.land`, binding, owner, current decision digest를 확인하고,
active adaptive wait와 동시에 실행되지 않게 기존 claim/CAS를 공유한다.
dispatch budget과 wait 횟수는 restart로 초기화하지 않는다.
130은 취소, 75는 경합, 결과 불명확은 재관측 대상으로 구분한다.

[autonomy_contract.rs](../crates/oms-command-autonomy/tests/autonomy_contract.rs)와
receipt module의 owner/reentry fixtures를 확장한다. local-only/publish-only 호환성, opt-in 부재,
다른 reviewer/head, merge 직후 crash, parked 상태의 base 이동, owner 교체,
proposal 변조, active wait, 중복 wake를 검증한다. 동일 head의 준비·게시·merge 시도가
허용 횟수를 넘지 않고, 관측 실패가 성공이나 새 head로 바뀌지 않아야 한다.

## 6. DL-03: 설치 보류 record 발행

소유자는 `oms-command-landing`이다. merge 사실과 설치 결과는 별도다.
native [services_control.rs](../crates/oms/src/services_control.rs)의 `after_land`
(기준 1845–1901)는 `scripts/oms`와 `crates/oms/Cargo.toml`이 없으면
`rc=0, status=not-applicable`을 반환한다. 해당 OMS checkout에서는 merge SHA에 묶인
`oms update`를 실행한다. #767은 **OMS 자체 update 복구**이며 일반 프로젝트의
local completion이나 범용 애플리케이션 배포 구현을 대신하지 않는다.
설치 의도가 있었고 CI proof 때문에 보류된 경우만 기록한다.
`--no-update` 또는 명시적 install opt-out을 retry 권한으로 바꾸지 않는다.

저장 위치의 한 제안은 기존 common-dir land store 안의 `pending/install.json`이다.
[notes.rs](../crates/oms-command-landing/src/notes.rs)가 top-level `*.json`을 receipt로
해석하므로 그 namespace에 `pending-install.json`을 추가하지 않는다.
parked round 4의 `pending-install.record`도 이미 그 scan을 피한다는 기록이 있으므로,
파일 이름 변경이나 migration 자체를 미해결 blocker로 남기지 않는다.
실제 branch를 확보해 기존 no-follow read와 lock/CAS를 검토한 뒤 저장 위치를 확정하고,
producer API로만 갱신한다. malformed pending 파일을 receipt로 승격하지 않는다.

필수 binding은 schema, generation, exact merge SHA, canonical destination, remote,
target, origin land request, installation intent, 보류 reason이다.
attempts와 last signed exit code는 mutable 상태다. raw stderr, shell command,
credential, 사용자 경로는 저장하지 않는다. 새 generation만 이전 pending을 대체할 수 있고,
오래된 worker가 새 generation을 삭제하거나 attempt를 증가시킬 수 없다.

merge terminal receipt를 먼저 정확히 저장한다. pending 기록 실패는 별도로 경고하고,
이미 끝난 merge를 `running`이나 “merge 실패”로 남기지 않는다.
pending 기록이 없는데 retry를 예약했다고 보고하지 않는다.
등록은 best effort이며 실패한 등록의 복구는 origin receipt로 확인할 수 있어야 한다.
이 경계는 round 4에서 고쳤다는 기록을 출발점으로 확인하며, 미수정이라고 가정해
같은 구현을 다시 추가하지 않는다.

## 7. DL-04: hourly sweep의 제한된 설치 재시도

[services_collab.rs](../crates/oms/src/services_collab.rs)의 기존 유지보수가 landing crate의
typed retry entrypoint를 호출한다. sweep이 receipt를 직접 스캔하거나 임의 설치 명령을
구성하지 않는다. provider child는 이 작업을 실행할 수 없다.

| 순서 | 검사와 처리 |
|---|---|
| Root | `Git::root`로 canonical repository root를 먼저 확정하고 state store와 install owner에 같은 root 전달 |
| Claim | pending 파일 no-follow bounded read; schema/generation/origin intent 검증; 기존 lock |
| Revalidate | canonical GitHub destination, remote/target, live target tip과 exact merge SHA 일치 |
| Proof | 바로 그 SHA의 full-scope CI 성공; affected CI 또는 PR head의 성공으로 대체하지 않음 |
| Dispatch | 현재 generation의 durable attempt intent 저장 뒤 기존 install owner 호출 |
| Settle | 성공이면 같은 generation만 삭제; 실패면 bounded attempts/last exit 갱신 |

live target이 다른 SHA로 이동하면 오래된 설치를 실행하지 않고 같은 generation만 종료한다.
새 record와 경쟁한 worker는 이를 지우지 않는다. 같은 generation의 실패는 최대 3회다.
CI 대기, lock 경합, paused branch의 rc 76 의미는 설치 실패와 분리해 검증한다.
unknown 결과는 설치 상태 관측으로 먼저 해결한다. 취소 130은 Git transport,
public CI fallback, storage lock, sweep 최상단까지 보존한다.
일반 오류 매핑으로 2 또는 75가 되지 않게 경계별 회귀 테스트를 둔다. 이 error mapping만으로
retry cancellation이 완성되지는 않는다. `check-ref-format`의 거절, `ci::latest`의 `None`,
`after_land`의 rc 0처럼 정상 반환 또는 건너뛰기로 처리하는 경로에서도 cancellable step 뒤
flag를 확인한다. target 이동과 설치 완료를 포함한 **모든 unlink 직전**에도 확인해,
취소를 `Ok(())`로 바꾸거나 취소 뒤 pending 증거를 삭제하지 않는다.

paused `RetryFixture`를 확보한 뒤 현재 [landing_contract.rs](../crates/oms-command-landing/tests/landing_contract.rs)에
최소 회귀 경로를 옮긴다. 먼저 round 4의 미해결 두 동작을 실패하는 fixture로 고정한다.

1. error뿐 아니라 `Ok`/`None`/rc 0 경계에 취소를 주입해 130과 pending 보존을 확인한다.
2. checkout의 하위 디렉터리로 호출해 canonical root의 store와 install target을 함께 사용하며,
   not-applicable을 설치 성공으로 간주해 부모 record를 삭제하지 않음을 확인한다.

병렬 실행 전에 executable stub 작성을 끝내고 이후에는 변경 없이 재사용하도록 fixture를
구성한다. `ETXTBSY`가 난 회차는 PASS로 세지 않으며, 한 번의 로컬 재통과만으로 병렬 검증
실패를 해소했다고 기록하지 않는다. 기존 `land notes` 오염 없음과 best-effort write 회귀도
보존한다. 추가로 symlink/oversize/malformed record, full CI 전/후, target 이동,
generation 교체, 설치 중 crash, attempt cap, child refusal, 각 helper cancellation을 검증한다.
유지보수 fixture는 한 sweep이 동일 설치를 중복 발행하지 않음을 확인한다.

## 8. 구현 순서와 에이전트 인계

M1 candidate gate를 먼저 완성한다. delivery 착수 시 **DL-00 → DL-01 → DL-02** 순서로
작은 PR을 만든다. 첫 PR은 publication replay와 그 crash fixture에 한정한다.
DL-03 → DL-04는 별도 후속이며 공유 `delivery.rs` 변경은 먼저 합쳐진 head로 다시 검토한다.
DL-03/04는 재개가 허용되는 시점에 parked round 4 diff와 회귀부터 확인하고,
남은 취소·subdirectory 실패를 재현한 뒤 고친다. 이미 수정됐다는 세 항목을 미완료 목록으로
되돌리거나 main의 일반 CI/transport helper 수정만으로 deferred retry까지 완료 처리하지 않는다.
[#784](https://github.com/eightmm/oh-my-setting/pull/784)의 cancellation 보강은 미병합 코드다.
현재 main과 겹치는 helper를 대조해 재사용하고, 새 retry 구현 및 정상 반환 경로의 검사와 구분한다.

| 실행 전 인계 항목 | 에이전트가 고정할 증거 |
|---|---|
| Baseline | 실제 main SHA, 관련 merged/open PR, 기준 이후 source 차이 |
| 작업 범위 | 선택한 DL 하나, owner module, 변경할 계약과 legacy 호환성 |
| 첫 회귀 | 이번 slice의 crash window를 재현하는 가장 가까운 기존 fixture |
| Identity | 불변 binding, CAS owner, unknown/changed/pending 분류와 재개 조건 |
| 부작용 수 | worker/review/create/merge/install 호출의 허용 횟수와 금지 단계 |
| 완료 기록 | 검토한 diff, 실행한 검사/CI의 exact SHA, 미실행·실환경 미확인 항목 |

기존 `landing_contract.rs`의 `expected_head_*`, `land_pr_draft_readiness_*`,
`land_reconcile_*`, `land_pr_installs_a_tree_equal_squash_and_defers_when_the_base_moved`
fixture를 재사용한다. saved-success replay, CI 중 head 이동, private receipt/lock 검증을
새 테스트로 복제하지 않는다. DL-01에는 이미 push된 branch에서 시작한 pinned exact-head land의
`merge.requested` 저장 후 crash(4절 필수 fixture)를 추가하고,
read-only observer의 write/merge/install 호출 0을 확인한다. DL-02 E2E는 land argv에
`--existing-pr`·`--expected-head`·`--no-update`가 있고 install 호출이 0임을 확인한다. DL-02에는 재시작 전후 합쳐
하나의 publication/merge identity만 유지되는 native CLI E2E를 추가한다.

각 구현 PR은 단위별 회귀 테스트, affected gate, root `./verify`, 독립 cross-family
`oms peer-review --gate`를 통과해야 ready 후보가 된다. 이 문서는 통과를 주장하지 않는다.

문서 reference 검증은 `tests/source-distribution-smoke.sh --docs-only`로 수행한다.
실행 코드에는 repository의 Rust 1.99.1과 dependencies, ShellCheck가 필요하다.
실제 merge/install 시험은 fixture 검증과 별도의 명시적 실행 권한 및 동일 SHA 증거가 필요하다.
기능 구현, 로컬 fixture, CI, 실제 환경 확인을 각각 기록하고 완료 조건 충족 시에만 이슈를 닫는다.
