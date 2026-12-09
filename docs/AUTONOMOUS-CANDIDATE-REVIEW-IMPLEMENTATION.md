# 후보 리뷰와 제한된 재작업 구현 명세

> 상태: **구현 에이전트 전달용 설계**. 이 PR은 문서만 변경한다.
> 기준 main: [53ee3b57e38e89b636c37276bd0eec8c776fb1cd][baseline], 2026-12-03.
> 추적: [#768][issue-768], 명세 PR [#778][pr-778], 재사용 구현 [#849][pr-849].
> 이 문서는 새 runtime 구현, 테스트 실행, 독립 gate 통과 또는 live 실행의 완료 증거가 아니다.

## 1. 목표와 작업 권한

첫 목표는 승인된 한 프로젝트의 write task를 다음 순서로 완주하는 것이다.

**worker → tests PASS → semantic FAIL → bounded repair → tests PASS
→ 새 후보 semantic PASS → 이미 허용된 patch landing → 다음 task.**

Plan의 Review 상태는 검토할 결과가 보존됐다는 뜻이며 semantic PASS가 아니다.
후보 리뷰는 코드가 요구사항을 충족하는지 판단하고, verifier는 고정된 기계 검증을 수행한다.
두 결과 모두 필요하다. 후보 PASS만으로 완료, 외부 게시 또는 merge 권한이 생기지 않는다.

이번 명세 PR의 범위는 설계와 source/test 연결이다.
이 명세를 구현 배정과 함께 받은 에이전트는 배정된 slice의 코드·테스트·PR을 준비한다.
실제 실행·게시 권한은 사용자 배정과 세션의 승인에서 확인한다. 문서 자체가 권한을 부여하지 않는다.
자동 merge·설치·release·계정/모델 변경은 이 명세의 구현 범위에 포함되지 않는다.

Main은 Provider Lead 중 하나가 맡는다. Main은 범위·배정·수락·최종 검증을 소유한다.
팀의 구현은 OMS-managed worker 또는 배정된 Lead가 수행하고 writer가 자기 결과를 승인하지 않는다.
작은 코드 조회에는 별도 Council을 만들지 않는다. 필요한 독립 reviewer 수는 기존 risk 정책을 따른다.

개별 프로젝트 완성 → 공통 UI → 멀티프로젝트 관제 순서를 유지한다.
새 scheduler, 별도 task 원장, 전역 Main, UI 개편, 외부 Jira/Slack/Linear 확대는 이 작업에 없다.
PR 이후 전달·중단 복구·설치 재시도는 [기존 전달 명세 PR #779][pr-779]에서 이어간다.
이 명세의 land는 우선 canonical task의 patch admission/commit 경계다.

## 2. 기준 소스에서 확인한 현재 상태

| 경계 | 현재 구현 | 구현할 차이 |
|---|---|---|
| Panel → Peer | [dispatch][src-dispatch]는 candidate 옵션을 만들고 [review][src-review]는 reviewer 시작 전에 거부한다. | indexed 후보 admission과 private checkout review producer |
| Peer outcome → Panel | 일반 outcome은 review_scope를 기록한다. Panel은 candidate patch와 seats·verify 결과를 포함한 outcome을 요구한다. | 실제 producer가 만든 공통 증거와 엄격한 consumer |
| Plan Review → land | [engine][src-plan]의 ReviewFence는 task·lease·artifact·patch·base를 고정한다. | semantic PASS를 별도 사실로 검증하는 canonical 조건 |
| 승인된 repair | #849는 sealed feedback·retained candidate를 같은 lease에 결속하고 변경·검증 후 Review로 돌린다. | semantic finding에서 이 primitive를 선택하고 새 후보를 리뷰하는 연결 |
| Autopilot 최종 리뷰 | [receipt][src-receipt]의 review_once가 goal/milestone 리뷰 intent와 replay를 보존한다. | 각 후보의 pre-land gate |
| 최종 FAIL 뒤 교정 | 기존 native fixture가 Main이 검토한 revision 이후 최종 PASS를 검사한다. | 후보 A의 FAIL→A 수정→새 PASS→A land를 다음 task와 함께 검사 |

현재 candidate 진입은 명시적으로 막혀 있다.
Consumer의 task+patch 중심 대조를 강화하는 것은 producer를 추가할 때의 통합 요구이며,
이 차이만으로 이미 사용 가능한 우회나 exploit이 있다고 주장하지 않는다.

### #849에서 재사용할 계약

- Plan Repair는 repair_count 0→1의 one-shot 전이다. 소비한 한도를 되돌리지 않는다.
- Sealed feedback은 parent-only이며 정확한 task digest와 lease에 묶는다.
- retained delegate event·provider·base·Plan·lease·epoch와 patch bytes를 다시 확인한다.
- 새 checkout에 이전 후보를 seed하고 그 후보를 수정한다.
- 새 결과는 patch 인코딩 차이만이 아니라 결과 tree도 이전 후보 및 base와 달라야 한다.
- 성공은 같은 lease의 Review로 돌아온다. resume-repair 자체는 land하지 않는다.
- serial 진입만 허용하며 land·auto-repair·parallel·route/verifier override와 조합하지 않는다.
- provider/verifier 종료 또는 cleanup이 불명확하면 원래 custody와 checkout을 보존한다.

재사용 지점은 [runner::resume_repair][src-runner], [Plan::read_repair_seed][src-plan],
[BoundDelegate::read_seed][src-plan-delegate]다.
새 repair worker나 성공 상태를 별도로 만들지 않는다.

## 3. 구현 순서와 PR 경계

| 순서 | 산출물 | 선행 조건 | 완료 판정 |
|---|---|---|---|
| CR-01 | indexed candidate producer + 공통 증거 validator + Panel 소비자 | 현재 main과 #849 | 실제 producer 결과로 수락되고 잘못된 결속은 호출/수락 전에 거부 |
| CR-02 | 기존 review 정책에 결속한 canonical Plan 필수 gate | CR-01 증거 계약 | strict task의 모든 land/finish 경로가 PASS 없이 진행 불가 |
| CR-03 | durable review→finding→repair→새 review 연결 | CR-02, #849 | serial FAIL→수정→PASS→허용된 land, 중복 dispatch 없음 |
| CR-04 | native 두 task E2E와 병렬·복구 확인 | CR-03 | 실제 CLI/Plan/Git 경계에서 다음 task까지 진행하고 실패 주입에도 결속 유지 |

### 첫 구현 PR: CR-01

제안 제목: `feat: review indexed candidates before acceptance`.

변경할 책임 범위:

1. Peer candidate 진입과 private review 실행.
2. 기존 Plan 계층의 작은 공통 증거 타입/validator.
3. Panel control, native acceptance, accepted-candidate replay의 validator 사용.
4. 해당 경계를 실제 producer와 연결하는 기존 fixtures.

일반 checkout review의 의미와 CLI 호환은 유지한다.
현재 존재하는 candidate 옵션을 엄격히 지원하며 불완전한 옵션 조합은 dispatch 전에 거부한다.
첫 지원 보장은 canonical Plan에 결속된 indexed write 후보에 대해 만든다.
그 결속이 없는 기존 입력을 묵시적으로 같은 보장으로 승격하지 않는다.

이 PR은 autonomy 자동 반복, 새 run 기본 정책, merge/install, UI를 변경하지 않는다.
Producer와 consumer를 함께 제출한다. PASS 문자열이나 caller-supplied JSON만 추가해
기존 consumer를 만족시키는 구현은 CR-01 완료가 아니다.

## 4. 증거의 identity와 보존 위치

아래는 **필요한 의미**다. 최종 필드명·정확한 JSON layout은 CR-01 코드 PR에서 고정한다.
중복 저장은 최소화하고 이미 보존한 immutable artifact의 reference/digest를 재사용한다.

| 결속 | 필요한 근거 | 무효화 조건 |
|---|---|---|
| owner | 원래 state repository와 canonical Plan owner; Room 결속이 있으면 그 lineage | 다른 owner, stale membership, owner 대조 불가 |
| task | plan_id, task_id, 검사 시점의 canonical task revision | 다른 task 또는 계약 revision |
| attempt | delegate event_id, attempt_id, operation_id | 중복/모호한 event, 다른 실행 결과 |
| lease | lease_id, lease_epoch, review lease | 교체·만료·불일치 |
| source | indexed delegate row와 artifact/patch path·bytes digest | 미indexed 파일, row/bytes 교체, 안전하지 않은 경로 |
| code | exact base commit, patch digest, 적용 후 result tree | 다른 base/tree 또는 source 변경 |
| scope | 원래 allowed/forbidden 및 verifier surface 계약 | 범위 이탈 또는 승인되지 않은 verifier 변경 |
| writer/reviewer | 고정 route와 실제로 확인 가능한 resolved/fallback family | 독립성 불명, 같은 family, 승인 밖 route |
| verifier | 고정 command/contract digest, 실행 결과, 검증 전후 snapshot | skip, nonzero, 미종료, tree/index 변경 |
| verdict | 선택한 required seats, verdict/source artifact digest, 전체 판정 | 누락·변조·모호한 verdict·미완료 seat |

기존 review-outcome의 event와 candidate patch field는 호환 소비자가 필요로 하는 위치에 둔다.
나머지는 하나의 versioned proof와 검증된 artifact reference로 묶을 수 있다.
과거 checkout-review row에 candidate provenance가 없으면 후보 PASS로 인정하지 않는다.
boolean verified 또는 자연어 “검토 완료”를 권한이나 증거 대신 사용하지 않는다.

### 실행 checkout과 evidence owner

검토 대상은 정확한 base에 patch를 적용한 private detached checkout이다.
Evidence와 replay intent는 원래 owner의 기존 저장소에 기록한다.
원래 source/Plan reader와 disposable execution CWD를 구별해 전달한다.
단순히 --repo를 scratch로 바꿔 기존 council을 재호출하고 evidence까지 scratch에 남기지 않는다.

기존 Worktree 생성·owner·admin lock·정리와 안전한 bounded reader를 재사용한다.
작업 tree의 .oms artifact 쓰기를 코드 변경으로 오인하거나 반대로 검토 코드를
artifact 예외로 숨기지 않도록 소유 경로와 candidate fingerprint 대상을 명시한다.
Private worktree는 Git 작업 분리이며 OS sandbox를 뜻하지 않는다.

## 5. CR-01: producer와 공통 consumer

### Producer 순서

1. parent/현재 task 권한, candidate 옵션 완전성, 필수 verifier를 확인한다.
2. 원래 owner의 indexed delegate row를 유일하게 선택한다.
3. retained artifact·patch bytes와 task/lease/base/scope를 확인한다.
4. 정확한 base의 private checkout을 생성하고 admit한 patch를 적용한다.
5. result tree와 검토 snapshot을 고정하고 원래 verifier와 독립 reviewer를 실행한다.
6. verifier/reviewer 이후 source·HEAD·index·tracked bytes/mode·관련 파일 identity를 대조한다.
7. source/verdict/verify artifact를 원래 owner에 보존한다. 아직 최종 PASS를 발행하지 않는다.
8. 종료와 cleanup을 확인한 뒤 complete outcome을 기록한다. 미확인 custody는 PASS/완료로 바꾸지 않는다.

caller 경로와 digest가 맞아도 indexed provenance가 없으면 dispatch하지 않는다.
Symlink·외부 경로·중복 index·변경된 bytes·없는 base는 provider 시작 전에 거부한다.
검토 대상은 부모 checkout의 현재 diff로 대체하지 않는다.

현재 adaptive review의 독립 family 검사와 위험도별 seat 선택을 재사용한다.
[현재 council 경로][src-peer]의 nonadaptive correlated-family 경고만으로 candidate PASS를 내지 않는다.
Fallback 실행 뒤에도 독립성을 다시 확인한다. 확인할 수 없는 served identity를 추정하지 않는다.
필요한 독립 reviewer가 없으면 park하며 임의 계정·모델로 우회하지 않는다.

Verifier/reviewer가 tree 또는 index를 바꾸면 exit 0이어도 PASS를 발행하지 않는다.
Dry-run/export-only, verifier skip, timeout, 중단된 seat는 새 PASS 증거가 아니다.
확인된 semantic FAIL과 transport/cleanup unknown을 다른 disposition으로 보존한다.

### Consumer와 dependency 방향

공통 validator의 자연스러운 위치는 기존 oms-command-plan 계층이다.
Peer·Panel이 이미 Plan에 의존하므로 Plan이 Peer를 호출하는 역의존을 만들지 않는다.
실제 provider 호출은 Peer가, 실행 순서는 Autonomy가 소유한다.
공통 validator는 source와 canonical identity를 재확인하고 증거 판정만 수행한다.

Panel의 [control::review_gate][src-control], [native acceptance][src-acceptance],
Plan의 accepted-candidate replay를 같은 판정에 연결한다.
Producer가 출력한 일부 scalar를 복사한 row나 다른 run의 PASS를 인정하지 않는다.
수락 직전 source와 현재 owner/task/lease를 다시 읽는다.
Candidate proof를 검사했다고 기존 scope, admission, landing, publication 검사를 생략하지 않는다.

다음 Rust 이름은 **개념 예시이며 현재 public API가 아니다**.

```rust
struct CandidateBinding {
    owner: OwnerRef,
    task: TaskRevision,
    delegate: DelegateEventRef,
    lease: LeaseRevision,
    base: CommitId,
    patch: ArtifactRef,
    result_tree: TreeId,
}
struct CandidateReviewProof {
    candidate: CandidateBinding,
    verifier: VerifierEvidence,
    required_seats: Vec<ReviewerEvidence>,
    verdict: ReviewDisposition,
}
enum ReviewDisposition { Pass, BlockingFail, Inconclusive, Cancelled }
fn validate_candidate_review(
    source: &CanonicalEvidence,
    expected: &CandidateBinding,
    proof: &CandidateReviewProof,
) -> Result<CheckedCandidateReview>;
```

기존 타입으로 의미를 표현할 수 있으면 재사용한다.
이 예시를 이유로 새 crate, 별도 policy registry 또는 task 저장소를 추가하지 않는다.

## 6. CR-02: canonical 필수 gate와 호환

기준 Plan에는 semantic-review-required 조건이 없다.
review_evidence는 patch/artifact hash snapshot이고 ReviewFence는 exact binding이다.
[contracts registry][src-contracts]는 accepted version의 staleness를 검사한다.
[project_contract][src-proposal]는 spec/scope/acceptance manifest를 고정한다.
이것을 이미 semantic gate가 구현된 것으로 해석하지 않는다.

정책의 출처는 기존 frozen autopilot contract.review_mode다.
기준 소스는 --draft-pr이면 gate, 그 외에는 shadow를 기본으로 선택한다.
이 문서와 CR-01이 그 현재 동작을 변경하지 않는다.

CR-02에서 새 보장을 구별할 version을 기존 계약 admission에 결속한다.
아래 candidate-v1은 설명용 보장 이름이며 최종 wire field 이름은 아니다.

| 계약 | 제안하는 처리 |
|---|---|
| 새 candidate-v1 unattended run의 gate 모드 | 계약 생성 시 candidate gate를 필수로 고정한다. 이후 flag 생략으로 해제할 수 없다. |
| 새 candidate-v1의 명시적 shadow/off | 기존 advisory/off 의미 유지; 완전한 unattended 보장으로 보고하지 않음 |
| 기존 schema/receipt | 기존 frozen 의미로 재개; 자동 upgrade, budget 초기화 또는 새 보장 주장 없음 |
| 기존 manual task | 기존 명시적 작업 의미 유지; strict 전환은 reviewed admission으로만 수행 |

Review 정책과 전달 권한은 별개다. draft_pr=false는 local-only 실행을 유지한다.
draft_pr=true도 별도 merge 승인이 없으면 publish-only이며 후보 PASS가 이를 승격하지 않는다.
기존 receipt를 일괄 publish-only로 해석하거나 원래 없던 게시 권한을 추가하지 않는다.

새 실행을 만들 때 `oms autopilot propose --unattended` 또는
`oms autopilot run --unattended`를 쓰면 gate가 기본값이다.
`--review-mode gate`와 `--draft-pr`는 `--unattended`를 함께 지정한 경우에만
candidate-v1을 채택한다. 단독으로 쓰면 기존 gate 동작을 유지한다.
일반 local 실행의 기본값은 shadow이며, 명시적 shadow/off는 full unattended 보장에 해당하지 않는다.
`--unattended`는 새 gate 계약을 선택하는 옵션이다. 기존 receipt는 frozen
정책으로 재개하며 gate 명령을 반복해서 전달할 필요가 없다.
새 `--unattended` 계약만 `candidate_review_version: 1`을 저장한다.
`--draft-pr`가 게시 권한을 별도로 결정한다.

candidate-v1 gate 실행은 reviewed admission 밖의 미완료 task를 거부한다.
Requirement는 canonical 계약에 지속돼야 한다.
claim metadata인 autopilot_owner_id나 호출자 env/flag만으로 필수 여부를 결정하지 않는다.

Plan::landing_review_fence/check_landing_review/land/finish에서 required proof를 확인한다.
특히 optional expected-review-binding이 빠져도 strict task는 semantic 검사를 생략할 수 없다.
[services_landing][src-services-landing]은 apply 전에 Action::Land를 거치므로 이 canonical 전이에서 차단한다.
Panel·plan-run·goal-drive·직접 task landing·finish/replay가 같은 조건을 따른다.
Finish는 proof를 재검증한 뒤 완료 receipt digest를 task에 저장한다.
이후 Plan 로드는 결속된 digest와 proof 파일을 확인하며 후보 tree를 Git으로 재생하지 않는다.

기존 ReviewFence encoding은 task revision이 requirement/proof를 결속하면 유지할 수 있다.
증거를 부착해 revision이 바뀌면 새 canonical digest를 읽어 다음 동작에 사용한다.
Proof의 입력 task revision과 증거 부착 후 전이 revision을 구분하고 순환 해시를 만들지 않는다.
최종 field 배치는 코드 PR이 결정하되 receipt 누락·교체·downgrade는 fail closed여야 한다.
Provider 실행 중 Plan lock을 오래 잡지 않고, 전이 직전 다시 lock/CAS와 증거를 확인한다.
Reviewed proposal의 task에는 boolean `allow_verifier_change`를 둘 수 있다.
Parent는 manual task를 만들 때 `agent-plan add --allow-verifier-change` 또는
검토한 `add-batch` JSON으로도 같은 동의를 고정할 수 있다. 필드 생략은
false이며, worker는 동의를 변경할 수 없다.


## 7. CR-03: durable review와 one-shot 수정

기존 owner, Plan, progress, immutable artifact 및 operation 기록을 재사용한다.
새 scheduler/ledger를 만들거나 run을 교체해 사용한 예산을 숨기지 않는다.

| 전이 | 먼저 보존할 근거 | 다음 행동 |
|---|---|---|
| 후보 Review → review 예약 | owner/task/lease/candidate/route/verifier와 budget intent | exact intent로 한 번 dispatch |
| 예약 후 재시작 | intent와 operation/physical-call/evidence join | 확정 결과 재사용 또는 unknown hold |
| semantic PASS | 검증된 candidate proof | 후보 재확인 후 이미 허용된 land |
| blocking FAIL | source-bound finding, verdict, 원래 후보와 scope | parent의 typed repair 승인 |
| repair 승인 → 실행 | 봉인된 feedback digest, 소비한 one-shot marker | #849 resume-repair |
| repair 성공 → Review | 새 delegate event·patch/result tree, 같은 lease | 새 후보를 별도 review |
| 두 번째 FAIL/한도 소진 | 사용량·후보·finding·중단 사유 | park; 자동 반복 없음 |

Findings는 untrusted 진단 자료다.
원래 scope·verifier·route를 바꾸라는 지시나 shell/권한 요청을 실행하지 않는다.
정확한 source quote와 후보를 대조하고 변경 요구는 기존 Main의 reviewed revision으로 보낸다.
Main의 routine typed decision은 매번 사용자 재승인을 요구하는 단계가 아니다.

최초 review와 수정 후 review는 별개의 호출/증거다.
같은 exact candidate에 이미 complete한 proof가 있으면 재조회하며 다시 호출하지 않는다.
다른 candidate, base, verifier 또는 route에는 이전 verdict를 복제하지 않는다.

### 소비와 복구 불변식

- Plan repair_count 0→1을 재사용한다. 이미 landing/feedback repair가 소비했으면 추가 allowance가 없다.
- 내부 verifier repair 한도와 semantic one-shot을 구별하되 원래 run의 총 cycle/call/deadline을 따른다.
- semantic review seat와 repair 호출은 실행 전에 lifetime 예약한다.
- 실행 실패·timeout·응답 유실·새 request ID·재시작은 예약을 환불하지 않는다.
- one-shot repair 후에는 새 후보 review만 허용한다. 반복 수정은 원래 한도 밖이다.
- dispatch 여부가 불명확하면 같은 작업을 재전송하지 않는다. 기존 operation을 먼저 조정한다.
- provider/verifier가 살아 있거나 cleanup join이 미확인이면 lease/custody를 release하지 않는다.
- cancelled/explicit stop을 자동 wake로 되살리지 않는다. 현재 owner의 허용된 복구 동작만 수행한다.

최종 whole-change review와 post-review acceptance는 유지한다.
후보별 PASS만으로 여러 task의 통합 의미나 전체 목표 충족을 대신할 수 없다.

## 8. CR-04: 수용 시나리오와 실패 주입

주 시나리오는 실제 native CLI·Plan·Git 경계를 쓰고 provider 응답만 제어하는 fixture다.
Task A: tests PASS→semantic FAIL→seeded repair→새 tests/PASS→land.
Task B: A의 완료 후 선택→review PASS→land.
기존 runtime이 요구하는 pre-review acceptance는 유지한다.
마지막에 전체 변경 whole-change review와 fresh post-review acceptance를 순서대로 수행한다.
A의 semantic PASS 전 land 호출 0, B로의 task 재결속 0, 중복 patch 적용 0을 검사한다.

| 주입 지점 | 필수 결과 |
|---|---|
| 미indexed/중복 delegate row | reviewer 호출 0; 원본 evidence 보존 |
| patch/artifact bytes, event/attempt/lease 교체 | dispatch 또는 수락 거부 |
| 다른 base/result tree의 같은 patch digest | 이전 PASS 재사용 거부 |
| task/owner/verifier 계약 변경 | strict land/finish 거부 |
| writer와 같은 family, fallback independence 불명 | PASS 없음; 원래 route 기록 보존 |
| verifier/reviewer가 코드·mode·index 변경 후 exit 0 | PASS 없음; 변경 후보를 정상 proof로 발행하지 않음 |
| required seat 누락/timeout/잘못된 verdict | inconclusive; land 0 |
| intent 저장 직전 crash | 예약/실행이 없다는 근거가 있을 때만 최초 진입 |
| intent 저장 후 또는 dispatch 응답 유실 | exact operation 재조회; blind resend 0 |
| verdict 저장 직후 crash | 같은 proof 재사용; budget 재차 차감/환불 없음 |
| repair 승인 후 crash/feedback 변조 | 원래 one-shot 유지; 변조 시 provider 호출 0 |
| repair가 이전 후보/base와 같은 결과 | 성공 거부; 두 번째 repair 없음 |
| provider/verifier cleanup unknown | custody 보존; 중복 worker 시작 없음 |
| 사용자 취소/명시적 stop | candidate-v1 계약의 strict task 하나라도 취소하면 전체 unattended run을 parent-stopped로 중단하고 해당 계약의 모든 task에 새 dispatch/land를 금지한다. 재개에는 새로 승인된 run이 필요하며 필요한 제한된 cleanup만 수행한다. |
| sibling 통합으로 base 이동 | 새 후보 고정과 필요한 새 review; 기존 PASS 재사용 없음 |
| review 중 겹치는 sibling scope | 충돌 작업 추가 배정 없음 |
| direct land/finish에 proof 인자 생략 | strict task 거부; legacy 동작과 구분 |
| 마지막 acceptance가 먼저 PASS | 미완료 task를 건너뛴 성공 없음 |

병렬 확장은 serial 완료 후 수행한다.
Review 중 scope/resource 점유와 직렬 landing, 최종 combined verification을 유지한다.
Base drift의 재검토도 기존 한도 안에 있어야 한다. 부족하면 park하며 새 예산으로 재시작하지 않는다.

### 기존 fixture에 연결

| 위치 | 재사용/확장할 함수 또는 경계 |
|---|---|
| [peer_contract.rs][test-peer] | plan_delegate_uses_exact_issued_lease_and_native_verified_result; review_read_worktree_mutation_fails_attempt_and_healthy_review_resolves_read_guard |
| peer_contract.rs | adaptive_review_bounds_calls_and_keeps_gate_requirements; review_gate_timeout_and_pinned_base |
| [Plan cli.rs][test-plan] | delegate_binding_keeps_the_issued_lease_and_fences_native_review; reviewed_evidence_refuses_substitution_and_keeps_exact_frozen_finish |
| [Panel parity][test-panel]·acceptance fixtures | 실제 candidate producer outcome과 strict 수락/replay 연결 |
| [autonomy_contract.rs][test-autonomy] | plan_run_resume_repair_seeds_exact_candidate_and_returns_to_review_without_landing |
| autonomy_contract.rs | plan_run_resume_repair_rejects_tampered_or_wrong_base_candidate_before_provider; plan_run_resume_repair_blocks_only_exactly_closed_failures |
| autonomy_contract.rs | plan_run_never_rebinds_a_selected_review_or_worker_operation; plan_run_retains_exact_running_lease_on_unknown_worker_outcome |
| [receipt.rs][src-receipt] | review_once intent/replay와 기존 adaptive reservation crash fixtures |
| [native_entry_contract.rs][test-native] | 새 두 task pre-land E2E; 기존 native_autopilot_review_repair_calls_the_worker_after_acceptance_passes는 최종 리뷰 회귀로 유지 |
| [parallel_run.rs][test-parallel]·[combined_verification.rs][test-combined] | review scope 점유, base 이동, 순차 통합과 최종 combined verification |

각 fault에 별도 framework나 중복 suite를 만들지 않는다.
가장 가까운 canonical fixture를 확장하고 기존 테스트가 대신 검증하는 범위를 PR에 기록한다.

## 9. 구현 에이전트 실행·반환 계약

### 시작 전

- 배정 CR ID, 기준 main SHA, 선행 PR의 실제 병합/검증 상태를 확인한다.
- CR별 구현 branch는 최신 main 또는 명시한 선행 구현 PR에서 만든다. 이 문서 전용 PR branch에 runtime 코드를 섞지 않는다.
- 해당 정의·호출자·예외·fixture와 현재 AGENTS/global rules를 읽는다.
- 이미 연결된 구현은 재작성하지 않고 자신의 파일 범위와 의존성만 확정한다.
- issuer, worker, reviewer, integrator의 역할을 구별하고 Main이 자기 구현을 리뷰하지 않는다.

### 구현과 검증

아래는 에이전트 내부 명령 예시다. 사용자에게 명령이나 .oms 조작을 맡기지 않는다.
Slice가 변경한 기존 test target/함수를 먼저 선택하며 매 편집마다 전 suite를 실행하지 않는다.

```bash
cargo +1.99.1 test --locked -p oms-command-peer --test peer_contract
cargo +1.99.1 test --locked -p oms-command-plan --test cli
cargo +1.99.1 test --locked -p oms-panel-core --test parity
cargo +1.99.1 test --locked -p oms-command-autonomy --test autonomy_contract
cargo +1.99.1 test --locked -p oms --test native_entry_contract native_autopilot
bash scripts/check.sh --affected --ci-parity --changed-from BASE --changed-to HEAD
./verify
```

BASE는 실제 검토한 기준 SHA로 대체한다.
위 target 중 변경한 범위만 먼저 실행하고 최종 exact revision에서 저장소의 필수 gate를 수행한다.
의존성이 이미 준비된 환경에서는 기존 offline 절차를 따른다.
Toolchain/fixture가 없으면 실행하지 못한 검사와 이유를 기록하며 PASS로 표시하지 않는다.

PR에는 다음을 반환한다.

1. CR ID와 변경 목적, 구현한 보장 및 명시적으로 남은 slice.
2. 기준 SHA·검증한 HEAD·변경 파일과 기존 owner/API 재사용 근거.
3. 요구 사항→source→canonical test 대응과 각 검사 command/exit/범위.
4. 독립 reviewer의 근거, 해결한 finding, 미해결 blocker.
5. 새/legacy/shadow/off 호환, state 복구와 rollback 영향.
6. PR URL 및 exact-head CI 상태. merge/install은 별도 승인 범위로 남긴다.

### 중단·조정 조건

Scope/verifier/권한을 바꿔야 하면 Main의 reviewed revision으로 돌린다.
기존 budget 소진, unknown launch/cleanup, 바뀐 owner/lease/base는 관련 전이를 보류한다.
증거가 있는 독립 작업은 계속할 수 있다. 기록을 지우거나 새 owner로 제한을 우회하지 않는다.
현재 허용된 routine 복구는 Main이 수행하며 사용자에게 내부 digest나 복구 명령을 요구하지 않는다.

## 10. 완료 주장에 필요한 증거

| 주장 | 필요한 증거 |
|---|---|
| 설계 완료 | 현재 source와 계약의 대응, 독립 문서 검토, reference 검사 |
| 구현/fixture 완료 | 해당 exact revision에서 native stubbed E2E와 fault matrix의 실행 결과 |
| CI 통과 | 검증한 동일 HEAD와 그 workflow scope; 이전 SHA 결과를 전용하지 않음 |
| 실제 무인 실행 완료 | 선택한 provider/model/host에서 목표·task·review·수정·land·복구 결과와 사용량 |
| 외부 전달/설치 완료 | #779의 별도 exact-head/권한/전달·설치 receipt |

이 명세 작성은 runtime test 또는 live proof를 새로 실행했다는 뜻이 아니다.
사용자에게 완료를 보고할 때 설계, source 구현, fixture 실행, CI, live 증거를 분리한다.
문서/CI의 존재만으로 #768이나 단일 프로젝트 전체 완료를 선언하지 않는다.

[baseline]: https://github.com/eightmm/oh-my-setting/commit/53ee3b57e38e89b636c37276bd0eec8c776fb1cd
[issue-768]: https://github.com/eightmm/oh-my-setting/issues/768
[pr-778]: https://github.com/eightmm/oh-my-setting/pull/778
[pr-779]: https://github.com/eightmm/oh-my-setting/pull/779
[pr-849]: https://github.com/eightmm/oh-my-setting/pull/849
[src-review]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-peer/src/review.rs
[src-dispatch]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-panel-core/src/dispatch.rs
[src-plan]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-plan/src/engine.rs
[src-runner]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-autonomy/src/runner.rs
[src-plan-delegate]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-peer/src/plan_delegate.rs
[src-receipt]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-autonomy/src/receipt.rs
[src-peer]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-peer/src/peer.rs
[src-control]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-panel-core/src/control.rs
[src-acceptance]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-panel-core/src/acceptance.rs
[src-services-landing]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms/src/services_landing.rs
[src-contracts]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-plan/src/contracts.rs
[src-proposal]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-plan/src/proposal.rs
[test-peer]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-peer/tests/peer_contract.rs
[test-plan]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-plan/tests/cli.rs
[test-panel]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-panel-core/tests/parity.rs
[test-autonomy]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-autonomy/tests/autonomy_contract.rs
[test-native]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms/tests/native_entry_contract.rs
[test-parallel]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-autonomy/tests/parallel_run.rs
[test-combined]: https://github.com/eightmm/oh-my-setting/blob/53ee3b57e38e89b636c37276bd0eec8c776fb1cd/crates/oms-command-autonomy/tests/combined_verification.rs
