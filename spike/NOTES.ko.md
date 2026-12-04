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

실제 실행은 저장소 루트에서 사용자 `systemd-run --user --slice=ally-jobs.slice -p MemoryMax=3G -p MemorySwapMax=1G`로 제한했다. `PATH`, `SPIKE_PWCLI`, `SPIKE_CHROME`, 작업 디렉터리를 서비스에 명시했다.
