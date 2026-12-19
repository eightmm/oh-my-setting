<p align="center"><img src="docs/assets/hero-providers.png" alt="oh-my-setting의 Rust 기반 OMS 허브가 산호색 픽셀 문양의 Claude Code, 청보라색 터미널 구름의 Codex, 다색 궤도의 Antigravity를 연결하는 모습" width="100%"></p>

<p align="center">
  <a href="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml"><img src="https://github.com/eightmm/oh-my-setting/actions/workflows/test.yml/badge.svg?branch=main" alt="CI"></a>
  <img src="https://img.shields.io/badge/rust-1.99.1-orange" alt="Rust 1.99.1">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20WSL2-0ea5e9" alt="Linux, macOS, WSL2의 Windows">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22c55e" alt="MIT license"></a>
</p>

<p align="center"><a href="README.md">English</a></p>

**oh-my-setting(OMS)**은 Git 저장소에서 선택한 코딩 CLI 하나를 시작합니다. Codex, Claude Code, Antigravity 또는 Codex 게이트웨이를 쓰는 Pi를 선택하세요. 평소처럼 파일을 수정하고 테스트를 실행하며 CLI의 서브에이전트를 쓸 수 있습니다. OMS는 작업 기록과 세션 복구를 지원하고, 필요할 때 다른 모델에 의견을 물을 수 있게 합니다.

## 빠른 시작

Linux, macOS, WSL2에서 Bash 5 이상과 curl을 사용합니다. 설치 프로그램은 공통 지침과 사용 가능한 CLI 연동을 설정합니다. 환경별 준비 사항과 복원 방법은 [설치 안내](docs/INSTALL.ko.md)를 참고하세요.

```bash
curl -fsSL https://raw.githubusercontent.com/eightmm/oh-my-setting/main/install.sh | bash -s -- --ref main
```

프로젝트 폴더에서 `oms`를 실행하고 CLI를 고르세요. Plan이나 Room을 만들거나 다른 모델을 호출할 필요 없이 바로 작업할 수 있습니다.

| 하고 싶은 일 | 명령 |
|---|---|
| tmux 패널과 함께 세션 시작 | `oms panel --layout split` |
| 에이전트를 추가로 실행하지 않고 패널만 보기 | `oms panel --watch` |
| 기존 패널 다시 열기 | `oms panel --reopen` |
| 내 판단을 기다리는 항목 확인 | `oms inbox` |
| 설치 점검 또는 업데이트 | `oms doctor` 또는 `oms update` |
| 일상 명령 또는 전체 목록 보기 | `oms list` 또는 `oms list --all` |

## 패널 읽는 법

<p align="center"><img src="docs/assets/panel-board.svg" alt="현재 과제, 메인 세션, 판단 대기 항목과 제공자별 활동을 보여 주는 패널 예시" width="100%"></p>

*Plan과 Room을 사용 중인 예시입니다. 기본 실행 시에는 선택한 CLI 하나만 시작합니다.*

기본 화면(Overview)은 Room에 지정된 과제를 먼저 보여 주고, 지정된 과제가 없으면 진행 중인 작업을 우선합니다. **Plan 진행률은 기록된 과제 상태를 기준으로 계산합니다.** PR을 병합해도 관련 과제가 자동으로 완료되지는 않습니다.

취소되지 않은 모든 과제의 마지막 갱신이 24시간을 넘고 유효한 작업 배정이나 Room 지정 과제가 없으면 기본 화면에서 해당 Plan의 목표와 진행률을 숨깁니다. 요약 화면(Summary)에서 다시 볼 수 있습니다. 작업 기록과 승인 대기 항목은 그대로 남습니다.

[패널 조작법](docs/TERMINAL-PANEL.md#keys) · [Plan 표시 기준](docs/TERMINAL-PANEL.md#goal-and-task-states) · [데스크톱과 SSH 연동](docs/DASHBOARD.md)

## 필요할 때 다른 모델에 묻기

변경 내용에 대한 독립적인 검토는 `oms peer-review`, 별도 worktree에서 범위를 지정한 수정은 `oms peer-delegate`를 사용합니다. 패치 수락과 게시에는 각각 권한이 필요합니다.

백그라운드 자문은 사용자가 현재 체크아웃에 허용할 제공자, 모델, 호출 한도를 먼저 정합니다. **기본적으로 상대 모델은 Git이 추적하는 파일과 그 파일의 미커밋 변경을 읽을 수 있습니다.** 실패하거나 취소한 호출도 한도에서 차감됩니다.

현재 권한은 `oms consult --auto-status`로 확인합니다. 커밋한 파일만 공유하려면 승인 시 `--committed-only`를 사용하세요. `oms consult --disable-auto`로 자동 자문을 중지할 수 있습니다.

승인 범위 안에서 에이전트는 질문을 보낸 뒤 하던 일을 계속하고, 나중에 같은 세션에서 답을 읽을 수 있습니다.

```bash
oms consult --auto --async --request-id parser-1 --intent diagnosis --prompt "어떤 입력에서 오류가 발생하나요?"
oms consult --result --request-id parser-1
```

답을 읽으면 수신 사실이 기록됩니다. 반영하기 전에 근거를 확인하세요. [자문 승인과 한도, 결과 복구](docs/NATIVE-COLLABORATION.md)

## 더 알아보기

- [프로젝트 맥락](docs/PROJECT-CONTEXT.md) · [작업 이력과 인수인계](docs/COMPONENTS.md#state-memory-and-handoff)
- [실행과 실험](docs/OMS-RUNTIME.md) · [SSH와 Slurm](docs/COMPONENTS.md#ml-and-hpc-components)
- [MCP, ACP와 로컬 A2A 테스트](docs/NATIVE-PROTOCOLS.md) · [오프라인 평가](docs/NATIVE-BENCHMARK.md)
- [전체 문서](docs/README.md) · [기여 안내](CONTRIBUTING.md)
