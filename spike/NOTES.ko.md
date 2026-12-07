# SSH attach 스파이크 작업 기록

- 지시문과 계획을 끝까지 읽었다. 임시 디렉터리 안에 SSH 키·서버 설정과 세션 상태를 넣고, 전용 루프백 연결만 사용하기로 했다. pi에는 제출 키를 보내지 않는다.

- 사용자 권한 OpenSSH 10.6p2로 임시 공개키 인증을 확인했다. herdr 0.9.5는 named server를 시작할 때 격리된 XDG 설정 디렉터리 아래에 자체 API 소켓을 생성한다. 임시 프로세스가 남지 않았음을 확인했다.

- Rust CLI와 임시 자원 실행기를 작성했다. `cargo build --locked`가 통과했다. 다음 단계에서 동일한 SSH 연결로 exec·PTY·소켓 포워딩을 함께 확인한다.

- OpenSSH 10.6p2에서 `AllowTcpForwarding no`는 로컬 포워딩 권한표를 막으므로 `AllowStreamLocalForwarding yes`만으로는 충분하지 않았다. 전용 루프백 sshd에서 `AllowTcpForwarding local`로 바꾸자 같은 SSH 연결에서 `pane.list`가 응답했다.
- 헤드리스 Chromium에서 셸 출력과 `한글 😀`를 확인했다. 첫 실행에서 `window-change` 뒤 pane 크기가 바뀌지 않아 PTY 실행 방법과 반영 시점을 재시험한다.
- PTY에서 셸을 `exec`로 교체한 뒤 `window-change`를 다시 확인했다. 창을 줄이자 `stty size`가 `30 98`에서 `25 85`로 바뀌었다. Ctrl+C로 `sleep 30`을 중단했고 종료 상태는 130이었다. 배포 패키지에 포함된 Vite 보조 모듈도 제공하자 브라우저 콘솔 오류 없이 끝났다.
- pi 편집기의 커서 좌표 대신 구분선 사이의 줄 수를 검사했다. 논리 Shift+Enter 뒤 빈 한 줄이 두 줄로 바뀌었고, 검사 문자열을 붙여 넣자 둘째 줄에 놓였다. 논리 Shift+Tab은 `low`를 `medium`으로 바꿨다. Ctrl+C로 입력을 지운 뒤 Ctrl+D로 종료했다. 프롬프트를 제출하거나 모델을 호출하지 않았다.

## 최종 검증

환경: OpenSSH 10.6p2, herdr 0.9.5, pi 1.8.0, npm 배포본 ghostty-web 0.4.0, 헤드리스 Chromium(ANGLE/AMD Radeon). 최종 증거는 `spike/output/playwright/ssh-7tg8z1l1/`에 있다. 실행 로그와 스크린샷은 로컬 산출물이며 Git에서 제외했다. 커밋과 푸시는 하지 않았다.

| 기준 | 결과 | 증거 |
|---|---|---|
| 1 | 올바른 SHA-256 지문으로 인증했다. 다른 지문은 클라이언트 키를 읽기 전에 거부했다. | `bridge.log`, `wrong-pin.log` |
| 2 | SSH exec로 `herdr pane list`를 읽었다. | `bridge.log`의 `EXEC pane list` |
| 3 | `herdr terminal attach` 출력을 로컬 WebSocket으로 표시했다. 셸 출력, `한글 😀`, 크기 변경, Ctrl+C를 확인했다. | `shell-resize-interrupt.png`, `browser.log` |
| 4 | 같은 SSH 연결에서 `direct-streamlocal@openssh.com`으로 같은 pane과 terminal ID를 조회하고 논리 키를 보냈다. | `bridge.log`의 `STREAMLOCAL pane.list`, `pane.send_keys` |
| 5 | raw mode 프로그램에서 Kitty 플래그 0과 1을 확인했다. 두 모드에서 키 4종을 두 경로로 보냈다. | `key-capture.png`, `browser.log`의 `modes`, `captures` |
| 6 | 논리 Shift+Enter는 줄바꿈을 넣었고 Shift+Tab은 생각 수준을 `low`에서 `medium`으로 바꿨다. 입력을 지우고 정상 종료했다. | `pi-before.png`, `pi-after.png`, `pane.log`의 `BEARDR_PI_EXIT_0` |
| 7 | Playwright, 격리 herdr 서버(`server stop`), WebSocket 서버, 임시 sshd를 종료했다. 임시 키와 소켓을 삭제했고 관련 프로세스와 포트는 남지 않았다. | `cleanup.log` |

### 소켓 요청과 바이트 비교

SSH로 연 Unix 소켓에 아래 JSON을 한 줄씩 보내고 줄바꿈을 붙였다. API 메서드는 `pane.list`와 `pane.send_keys`다.

```jsonl
{"id":"beardr-spike","method":"pane.list","params":{}}
{"id":"beardr-spike","method":"pane.send_keys","params":{"pane_id":"w1:p1","keys":["shift+enter"]}}
```

| 키 | Kitty 꺼짐: 논리 | Kitty 꺼짐: ghostty-web | Kitty 켜짐: 논리 | Kitty 켜짐: ghostty-web |
|---|---|---|---|---|
| Shift+Enter | `0d` | `0d` | `1b 5b 31 33 3b 32 75` | `0d` |
| Alt+Enter | `1b 0d` | `1b 0d` | `1b 5b 31 33 3b 33 75` | `1b 0d` |
| Shift+Tab | `1b 5b 5a` | `09` | `1b 5b 39 3b 32 75` | `09` |
| Ctrl+Shift+Up | `1b 5b 31 3b 36 41` | `1b 5b 31 3b 36 41` | `1b 5b 31 3b 36 41` | `1b 5b 31 3b 36 41` |

### 계획에 반영할 점과 남은 문제

- 검증한 조합에서는 터미널 표시와 원시 입력을 PTY로 처리하고, 수식키 조합을 herdr 논리 키로 처리할 수 있다. Kitty 모드에서 ghostty-web 원시 경로가 변형 Enter를 구분하지 못했으므로 pi 입력창에서 이 경로에만 의존해서는 안 된다.
- 각 논리 키 요청은 소켓 채널 개설부터 응답까지 루프백에서 101.13–101.64ms가 걸렸다. 병목의 위치와 원격 환경 지연은 확인하지 않았다. 지속 채널을 재사용하면 빨라질지는 후속 측정이 필요하다. 포워딩이 성공했으므로 exec 대안의 지연은 측정하지 않았다.
- OpenSSH 10.6p2는 `AllowTcpForwarding no`일 때 Unix 소켓 포워딩도 거부했다. 전용 루프백 sshd에서 `AllowTcpForwarding local`을 사용한 결과이며, 기존 서버 설정·접근 정책과 다른 OpenSSH 버전은 검증하지 않았다.

### 재현 명령

```sh
cargo fmt --check --manifest-path spike/Cargo.toml
cargo build --locked --manifest-path spike/Cargo.toml
SPIKE_PWCLI=/path/to/playwright-cli SPIKE_CHROME=/path/to/chromium python3 spike/run.py
```

실제 실행은 저장소 루트에서 사용자 `systemd-run --user --slice=<별도 slice> -p MemoryMax=3G -p MemorySwapMax=1G`로 제한했다. `PATH`, `SPIKE_PWCLI`, `SPIKE_CHROME`, 작업 디렉터리를 서비스에 명시했다.

## gen-1 그래픽과 직접 attach 스파이크

- 계획과 기존 소스 조사 결과를 확인했다. 설치된 herdr 0.9.5로 새 named server를 열고, 원래 세션과 자격 증명을 상속하지 않는다. 외부 저장소의 코드를 복사하거나 경로 의존성을 두지 않고, 스파이크에서 사용하는 gen-1 메시지만 기록한다.
- 첫 격리 실행에서 비활성 연결은 포커스 여부와 관계없이 scene을 받지 못했다. 활성 연결은 대상 탭 또는 현재 열린 다른 탭의 그래픽을 받았다. 대상 PTY는 40×20을 유지했지만 소켓 API가 보고한 공유 레이아웃은 바뀌었다. 출력 스크롤과 Kitty 삭제로 배치가 바뀌었다. 다음에는 부분 갱신을 포함한 VT 출력을 재생해 실제 TUI 탭·포커스와 attach의 좌표를 따로 확인한다.

### 결론

herdr 0.9.5에서는 `terminal attach`를 유지한 채 gen-1 scene을 받을 수 있지만, **부작용 없이 대상 pane의 그래픽만 계속 받는 방법은 확인하지 못했다.** 비활성 surface는 메타데이터만 보낸다. 활성 surface는 탭 단위로 동작하고, 포커스를 요청하지 않아도 공유 레이아웃을 바꾼다. 같은 40×20을 선언해도 탭 전체를 40×20으로 그리므로 분할 pane에서 attach에 보이는 이미지가 누락될 수 있다.

### 실측 결과

herdr 0.9.5의 격리된 named server를 사용했다. 탭 A에는 좌우로 나뉜 두 pane이 있고, 대상은 오른쪽 pane이다. 탭 B에는 pane이 하나 있다. 로컬 TUI는 100×32 PTY에, 대상 `terminal attach`는 40×20 PTY에 연결했다. pane 안에서 16×16 PNG를 Kitty `a=T,f=100`으로 출력하고, 같은 커서 위치에 텍스트 좌표 표식 `@`와 `&`를 남겼다. 좌표는 0부터 세며, 크기는 열×행이다. 모든 gen-1 연결은 로컬 `remote-client-bridge`에서 `direct_graphics:false`를 사용했다.

| 시험 | 받은 그래픽 | attach와 TUI에 미친 영향 |
|---|---|---|
| 1. 비활성, TUI가 A를 보는 상태 | welcome과 snapshot은 왔지만 `PaneSurface`는 0건이었다. 새 이미지를 출력하고 1초 이상 기다려도 같았다. | 대상 PTY는 40×20이었다. 새 표식이 계속 도착했고 TUI는 A와 오른쪽 pane 강조를 유지했다. 공유 탭 영역은 74×31을 유지했다. |
| 1. 비활성, TUI가 B를 보는 상태 | `PaneSurface`는 0건이었다. | 대상 PTY와 attach는 유지됐고 TUI는 B에 남았다. 공유 탭 영역도 그대로였다. |
| 2. A에서 100×32 surface 활성화, `tab.focus` 생략 | A의 두 pane에서 scene을 받았다. | 대상 PTY는 40×20, 왼쪽 PTY는 34×29였다. TUI에 보이는 분할 위치와 오른쪽 pane 강조는 그대로였지만, 소켓 API가 보고한 공유 영역은 74×31에서 100×32로 바뀌었다. |
| 2·4. A에서 attach와 같은 40×20 surface 활성화, `tab.focus` 생략 | A의 scene은 왔지만 대상 pane이 surface에서 17×18이어서, attach에 보이는 `(30,14)`의 이미지가 빠졌다. `(6,5)`의 이미지는 3×2였다. | 대상 PTY와 TUI의 탭·강조·분할 위치는 유지됐다. 공유 영역은 74×31에서 40×20으로 바뀌었다. |
| 2. B에서 100×32 surface 활성화, `tab.focus` 생략 | B의 그래픽만 왔다. 배경 탭 A의 대상 그래픽은 오지 않았다. | attach는 40×20으로 유지됐고 TUI는 B에 남았다. 공유 영역은 74×31에서 100×32로 바뀌었다. |
| 2. B에서 100×32 surface 활성화 후 gen-1으로 `tab.focus(A)` 호출 | gen-1 scene이 B에서 A로 바뀌어 대상 그래픽을 받았다. | 실제 TUI는 B에 남았지만 소켓 API가 보고한 포커스는 B의 pane에서 A의 대상 pane으로 바뀌었다. A 왼쪽 pane의 실제 PTY는 34×29에서 47×30으로 바뀌었다가 브리지를 닫자 복구됐다. 대상 attach는 40×20을 유지했다. |
| 3·4. 좌표·크기 | 100×32 surface에서 오른쪽 `inner_rect` 원점 `(51,1)`을 배치 `(57,6)`, `(81,15)`에서 빼면 attach의 `@` `(6,5)`, `&` `(30,14)`와 각각 일치했다. 두 배치 모두 요청한 3×2였다. PNG는 16×16 RGBA 1,024바이트로 전달됐으며 테스트 픽셀의 해시와 일치했다. | 배치의 원점과 잘리는 범위는 **gen-1 탭 surface**를 따르지만, 잘리지 않은 배치의 상대 위치는 **실제 attach PTY**의 글자와 맞았다. `pane layout`과 `api snapshot`은 바깥 `rect`를 준다. 같은 100×32에서 우측 `rect`는 `(50,0)`으로, 그 값을 빼면 한 셀씩 어긋났다. `pane list`에는 사각형이 없었다. |
| 5. 출력 스크롤, attach 스크롤, 삭제 | 출력 줄바꿈 두 번에 `@` 배치 `(6,5)→(6,3)`을 받았다. attach PageUp은 다시 `(6,5)`로, PageDown은 `(6,3)`으로 되돌렸다. 각 위치는 attach 글자와 맞았다. Kitty 삭제는 해당 배치를 다음 `PaneSurface`에서 빼고 나머지는 유지했다. | attach는 연결을 유지했다. PageUp/Down 때 같은 탭을 보던 TUI의 내용도 함께 스크롤했다. 서버가 스크롤을 반영한 좌표를 보내므로 오프셋을 다시 더하거나 빼지 않는다. |

### 권장 절차와 계획에 반영할 점

> 2026-12-08: 사용자 결정 57a에 따라 탭을 자동으로 바꾸지 않던 이전 결정을 바꿨다. 웹과 Android에서는 pane에 연결하거나 입력권을 얻을 때 해당 탭에 포커스를 맞춘다. 아래 내용은 스파이크 당시의 권고다.

- 0.9.5 제품 경로에서는 그래픽 연결을 기본으로 활성화하거나, 대상 탭을 보려고 `tab.focus`를 자동 호출하지 않는다. 부작용을 허용한 격리 검증에서만 `direct_graphics:false`로 연결한 뒤 surface를 활성화한다. 대상 탭이 이미 선택돼 있다면 `tab.focus`를 생략한다. `surface_size`는 pane 크기가 아니라 탭 전체 크기이므로 attach 크기와 단순히 같게 선언하지 않는다.
- 격리 검증에서 그리려면 snapshot과 같은 탭을 나타내는 `PaneSurface`에서 대상 pane ID로 placement를 골라 `inner_rect` 원점을 뺀다. 이미지 키로 asset을 보관하고, 이후 scene에 빠진 placement는 지운다. 장면의 좌표에는 스크롤과 잘림이 이미 반영되어 있다. surface에서 이미 잘려 사라진 배치는 클라이언트가 복원할 수 없다.
- herdr에 필요한 것은 foreground 승격, 크기 claim, `tab.focus` 없이 pane 또는 terminal ID를 지정해 **attach와 같은 표시 범위**의 이미지·배치를 읽는 구독이다. 그 구독은 pane 기준 원점과 실제 뷰포트를 알려 주고 스크롤·잘림·삭제를 반영해야 한다. `docs/plan.ko.md`의 0단계 완료 기준에는 attach PTY 불변뿐 아니라 공유 레이아웃, 다른 pane PTY, TUI 탭·포커스를 보존하는 조건도 적는 편이 좋다. 제품 적용은 이 조건을 확인한 뒤로 미룬다.
- 이번 시험은 로컬 Linux, 고정 폭·높이의 Kitty PNG와 현재 herdr 버전에 한정한다. pi 자체, SSH, 브라우저 합성, resize 중 독립 스트림의 동기화는 검증하지 않았다.

### 재현과 증거

```sh
python3 -m py_compile spike/gen1_graphics{,_wire,_vt}.py
python3 spike/gen1_graphics.py       # Linux, PATH에 herdr 0.9.5가 필요하다
```

이 호스트에서는 `systemd-run --user --slice=<별도 slice> -p MemoryMax=512M -p MemorySwapMax=128M --wait --pipe` 아래에서 실행했다. 최종 증거는 `spike/output/gen1-graphics/run-jhjapnzn/`에 있다. `timeline.jsonl`에는 PTY 크기, API 포커스·레이아웃, 연결 상태가, `screens.jsonl`에는 `attach.pty.bin`과 `tui.pty.bin`을 재생한 화면과 TUI 강조가 있다. 브리지별 `*.jsonl`에는 디코딩한 scene이, `*.frames.bin`에는 원래 프레임이 있다. 정상 실행과 SIGTERM 중단 실행(`run-0yoyma2a/`) 모두 `cleanup.jsonl`에 남은 PID `[]`와 소켓 없음이 기록됐다. 산출물은 Git에서 제외했다.
