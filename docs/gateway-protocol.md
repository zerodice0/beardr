# beardr 웹 게이트웨이 프로토콜

이 문서는 `beardr-gateway`와 브라우저의 WebSocket Transport 사이의 계약을 정의한다. [`docs/plan.ko.md`](plan.ko.md)의 웹 경로와 [`frontend/src/transport.ts`](../frontend/src/transport.ts)의 인터페이스를 구현한다.

## 시작과 인증

1. herdr 플러그인 `io.github.zerodice0.beardr`를 빌드하면 `target/release/beardr-gateway` 및 `frontend/dist`가 생성된다. herdr가 시작할 때 `beardr-gateway start`를 실행한다. 이미 해당 게이트웨이가 동작한다면 아무것도 바꾸지 않는다. `start`, `stop`, `status`는 플러그인 동작이나 같은 이름의 CLI 명령으로도 실행할 수 있다. `run`은 포그라운드에서 실행한다.
2. 플러그인의 **Phone setup** pane은 HTTPS 주소를 표시한다. 설정이 없으면 해당 포트에 새 꼬리망 전용 Serve 설정을 추가할지 명시적으로 확인한다. 배포 호스트에 Tailscale HTTPS가 활성화되어 있고 현재 계정에 Serve 변경 권한이 있어야 한다. 변경 직전에 설정을 덮어쓰지 않도록 기존 설정에서 받은 ETag를 `If-Match`로 제시한다. 포트 충돌, Funnel, 동시 변경이 있으면 설정을 바꾸지 않는다. 이미 같은 주소와 소켓을 쓰면 다시 설정하지 않는다. 게이트웨이를 중지해도 Serve 설정은 남는다.
3. 실행 중인 게이트웨이는 `unix:/…/http.sock`을 제공한다. Tailscale 1.104.7의 `tailscale serve --help`가 이 대상 형식을 지원한다. 게이트웨이는 네트워크 포트에서 수신하지 않는다. Unix 소켓 디렉터리는 `0700`, 소켓은 `0600`이고 게이트웨이는 커널이 보고한 접속자의 UID가 tailscaled UID와 일치하는지 확인한다. 기본값이며 권장하는 구성은 root 권한의 `tailscaled`다. Tailscale Serve가 설정한 HTTPS 및 전달 주소를 확인하고 Funnel은 거부한다. `Tailscale-User-*` 헤더는 신원 확인에 쓰지 않는다.
4. 게이트웨이는 LocalAPI `whois`로 원격 노드와 사용자 ID를 확인하고 로컬 노드 소유자와 비교한다. 양쪽 노드에 Tailscale 태그가 없으며 같은 사용자가 소유하면 코드와 쿠키가 필요 없다. 그 밖의 식별 가능한 꼬리망 노드는 코드와 쿠키가 필요하다. 신원을 확인하지 못하면 거부한다.
5. **Phone setup**은 10분간 유효한 6자리 코드를 발급한다. QR은 `https://<host>/#pair=012345` 형식이다. 코드가 HTTP 요청이나 Referer에 실리지 않도록 URL 조각에 넣는다. 프런트엔드는 조각을 읽은 뒤 주소 표시줄에서 제거하고, `/api/session`이 401인 경우에만 코드를 제시한다. 코드를 다시 발급하면 이전 코드가 폐기되고, 한 번 사용하거나 5회 틀리면 코드가 폐기된다.
6. 코드가 틀릴 때마다 해당 IP의 재시도 대기 시간이 1초부터 지수적으로 늘고 60초에서 멈춘다. 모든 IP에서 최근 10분 동안 50회 실패하면 잠시 모든 페어링 시도를 제한한다. Ovis의 6자리 코드 표기(선행 0, 표시용 구분자 허용) 및 쿠키 속성(`HttpOnly`, `SameSite=Strict`, 수명 31,536,000초)을 따른다. 여기서는 HTTPS가 필수이므로 `Secure`, `Path=/`, `__Host-` 접두어를 항상 쓴다. 쿠키 토큰 원문은 디스크에 저장하지 않는다. 기기를 해지하면 이후의 인증이 거부되며 열린 WebSocket도 종료된다.
7. 변경 요청과 WebSocket 업그레이드는 Serve가 전달한 HTTPS 주소와 정확히 일치하는 `Origin`이 필요하다. 보안 헤더에는 `script-src 'self' 'wasm-unsafe-eval'`, `object-src 'none'`, `frame-ancestors 'none'`이 포함된다.

설정은 `$(herdr plugin config-dir io.github.zerodice0.beardr)/env`에 `KEY=value`로 작성한다. 셸 문법이나 변수 치환은 실행하지 않는다. 환경 변수가 파일보다 우선한다.

| 설정 | 기본값 및 용도 |
| --- | --- |
| `BEARDR_HTTPS_PORT` | `443`. 기존 Serve 설정이 있다면 다른 비어 있는 HTTPS 포트를 쓴다. |
| `BEARDR_TAILSCALED_SOCKET` | Linux/WSL: `/run/tailscale/tailscaled.sock`, macOS: `/var/run/tailscaled.socket`. Unix LocalAPI를 제공하는 독립 `tailscaled`가 필요하다. |
| `BEARDR_TAILSCALED_UID` | `0`. 요청을 보낼 수 있는 Unix 소켓 피어의 UID. root 또는 게이트웨이 실행 계정이 아닌 데몬은 기본 소켓 권한으로 접속할 수 없다. 동일 UID 구성은 동일 사용자 프로세스를 신뢰한다. |
| `BEARDR_HERDR_SOCKET` | 현재 herdr 플러그인이 넘긴 `HERDR_SOCKET_PATH`. 플러그인 외부에서 실행하면 대상 서버의 소켓을 지정한다. |
| `BEARDR_HERDR_BIN` | `herdr`. `terminal attach`에 쓸 실행 파일. |
| `BEARDR_HOST_LABEL` | `This PC`. pane 목록에 들어갈 호스트 표시 이름. |
| `BEARDR_STATE_DIR` | 소켓 경로 길이를 제한하려고 플러그인 상태 경로를 바탕으로 `/tmp`에 짧은 경로를 만든다. herdr 플러그인에서는 기기 목록을 별도의 플러그인 상태 디렉터리에 보관한다. 이 값을 지정하면 소켓과 기기 목록을 모두 지정한 절대 경로에 둔다. |
| `BEARDR_DIST_DIR` | 플러그인 루트의 `frontend/dist`. |
| `PI_CODING_AGENT_DIR` | `$HOME/.pi/agent`. |

## HTTP API

별도로 표시하지 않은 응답 본문은 JSON이다. 인증이 필요한 API를 인증 없이 쓰면 401과 `{"error":{"code":"unauthenticated"}}`를 돌려준다. API 응답은 캐시하지 않는다. 정적 파일에는 페어링 화면도 포함되므로 Tailscale Serve로 접근한 기기에는 쿠키 없이 제공한다.

| 메서드·경로 | 요청과 성공 응답 |
| --- | --- |
| `GET /api/session` | `{"role":"owner"}` 또는 `{"role":"device","deviceId":"…"}`. 미인증은 401. |
| `POST /api/devices/pair` | `{"code":"012345","label":"Phone"}`. `label`은 선택. 성공은 204 및 `Set-Cookie`. 틀렸거나 만료된 코드는 401 `invalid_code`와 `error.attemptsRemaining`(남은 시도 횟수, 0이면 새 코드 필요), 제한은 429 `rate_limited`와 `Retry-After`(초). |
| `GET /api/devices` | 주인 전용. `{"devices":[{"id":"…","label":"Phone","createdAt":1750000000}]}`. `createdAt`은 Unix 초. |
| `DELETE /api/devices/{id}` | 주인 전용. 성공 204, 없는 기기 404. |
| `GET /api/panes` | `PaneInfo[]`. 예: `[{"paneId":"p1","terminalId":"term-1","label":"Shell","host":{"id":"local","label":"This PC","platform":"linux"},"workspace":{"id":"w1","label":"Work"},"tab":{"id":"t1","label":"Shell"}}]`. `agent`는 있을 때만 포함한다. |
| `GET /api/keybindings?hostId=local[&path=…]` | `{"text":"{}"}` 또는 파일이 없으면 `{"text":null}`. 기본값은 pi 에이전트 디렉터리의 `keybindings.json`. 절대 경로 및 `~/` 경로도 이 디렉터리 아래에서만 허용한다. 상대 경로는 디렉터리를 기준으로 해석한다. `keybindings.json` 이름만 허용하고 상위 경로 이동과 심볼릭 링크를 거부한다. |
| `GET /api/ws` | 인증 및 Origin 검사를 통과하면 WebSocket으로 업그레이드한다. 한 연결은 한 번의 attach를 맡는다. |

## WebSocket

모든 메시지는 JSON 텍스트다. 터미널 출력은 임의의 바이트를 전달할 수 있도록 표준 Base64를 사용한다. `cols`는 1–500, `rows`는 1–300이어야 한다. 연결 직후 5초 안에 다음 둘 중 하나를 보낸다.

| 방향 | 메시지 예시 | 설명 |
| --- | --- | --- |
| 브라우저 → 게이트웨이 | `{"type":"attach","hostId":"local","terminalId":"term-1","cols":80,"rows":24}` | attach를 열거나 공유한다. 처음 들어온 브라우저가 입력권을 얻는다. 다른 브라우저는 관찰자다. |
| 브라우저 → 게이트웨이 | `{"type":"take-over","hostId":"local","terminalId":"term-1","cols":80,"rows":24}` | 첫 메시지로만 보낸다. 게이트웨이 내부의 입력 연결을 바꾸거나, 다른 herdr 클라이언트가 독점 중이면 `terminal attach --takeover`로 가져온다. |
| 게이트웨이 → 브라우저 | `{"type":"snapshot","offset":4,"data":"dGVzdA=="}` | 이전 출력의 마지막 최대 128 KiB를 한 번 보낸다. 이전 출력이 없으면 `offset:0`, `data:""`다. |
| 게이트웨이 → 브라우저 | `{"type":"pty-data","offset":6,"data":"DQo="}` | 새 출력. `offset`은 이 연결의 재전송분을 포함한 누적 원본 바이트 수다. |
| 브라우저 → 게이트웨이 | `{"type":"pty-ack","offset":6}` | 렌더러가 처리한 마지막 누적 오프셋. 이전/중복 ACK는 무시하고, 미래 오프셋은 오류로 처리한다. |
| 게이트웨이 → 브라우저 | `{"type":"input-ready"}` | attach의 첫 화면을 확인하고 입력권을 얻으면 보낸다. 입력권을 가진 브라우저가 닫히면 가장 먼저 접속한 관찰자가 입력권을 얻는다. |
| 브라우저 → 게이트웨이 | `{"type":"input","id":1,"data":"한글"}` | UTF-8 원시 입력을 attach PTY에 쓴다. `data`는 Base64가 아니다. |
| 브라우저 → 게이트웨이 | `{"type":"send-keys","id":2,"keys":["shift+enter"]}` | pane ID로 herdr의 `pane.send_keys`를 호출한다. 기존 목록에 논리 키 전송이 없어 별도 메시지를 추가했다. |
| 게이트웨이 → 브라우저 | `{"type":"input-accepted","id":2}` | 해당 입력을 호스트가 받아들였다. 입력 Promise를 실제 호스트 응답에 맞춰 완료할 수 있도록 추가했다. |
| 브라우저 → 게이트웨이 | `{"type":"resize","cols":100,"rows":32}` | 입력권이 있는 연결만 크기를 바꾼다. |
| 브라우저 → 게이트웨이 | `{"type":"detach"}` | 이 연결을 끝낸다. herdr의 원래 pane 프로세스는 종료하지 않는다. |
| 게이트웨이 → 브라우저 | `{"type":"pty-exit","reason":"pty-exit","exitCode":0}` | 종료 이유(`normal`, `takeover`, `flow-control`, `pty-exit`). `exitCode`는 확인할 수 있을 때만 보낸다. |
| 게이트웨이 → 브라우저 | `{"type":"error","id":2,"code":"input_failed"}` | `id`가 있으면 해당 입력만 실패했다. `id`가 없는 `attach_busy`/`error`는 스트림을 종료한다. |

브라우저는 `input`과 `send-keys`를 단일 FIFO에 넣고, 응답을 받기 전에는 다음 입력을 보내지 않는다. `id`는 32비트 부호 없는 정수다. 서버는 PTY 기록 완료와 `pane.send_keys` 응답을 순차로 기다린다. **herdr 0.9.5의 attach CLI는 원시 입력이 pane까지 도착했는지 확인해 주지 않는다.** 먼저 PTY에 쓴 원시 입력을 논리 키가 pane에서 앞지를 수 있으므로, 현재 보장 범위는 게이트웨이에서 두 전송을 시작하는 순서다. pane에서까지 순서를 보장하려면 herdr에서 입력 확인 또는 동일한 입력 채널을 지원해야 한다. 입력 연결이 끊기면 Transport는 진행 중인 Promise와 큐를 거부한다. 실패한 입력은 자동으로 다시 보내지 않는다.

## 흐름 제어 및 종료

- 브라우저는 고정 버전의 ghostty-web `Terminal.write()`가 WASM에서 바이트를 동기적으로 파싱하고 반환한 뒤 ACK를 보낸다. 탭이 숨겨지면 멈출 수 있는 `requestAnimationFrame` 기반 콜백은 기다리지 않는다. 처리하지 않은 출력의 ACK는 보내지 않는다. 브라우저나 운영체제가 페이지 자체를 멈추면 ACK도 멈출 수 있다.
- 한 구독의 미확인 출력이 256 KiB에 차면 PTY 읽기를 중단한다. 남은 모든 구독의 미확인 출력이 64 KiB 이하가 되면 읽기를 재개한다. 중단 상태에서 64 KiB를 넘은 구독의 ACK가 2초 동안 전진하지 않으면 해당 구독만 4008로 종료한다. 출력 중단과 입력 경로는 독립적이다.
- 마지막 연결이 떠난 뒤에도 최대 30초 동안 attach를 유지한다. 이 사이 다시 연결하면 마지막 최대 128 KiB를 재전송한다. 프런트엔드는 새 터미널에 재전송분을 적용하고, 연결별 오프셋으로 ACK를 보낸다. 이전 연결의 입력은 다시 보내지 않는다. 재전송분은 터미널 스냅샷이 아니라 바이트열의 끝부분이므로 임의의 ANSI 상태를 완전히 복원할 수 없다.
- Close 코드 `1000`은 `normal` 또는 `pty-exit`, `4008`은 `flow-control`, `4009`는 `takeover`, `1011`은 `error`(`attach_busy` 포함)다. 전송 버퍼까지 막힌 경우에는 종료 프레임이 전달되지 않을 수 있다. `takeover`라면 “다른 클라이언트가 가져감”을 표시한다. `attach_busy`인 경우 사용자가 명시적으로 `take-over`할지 결정한다.

| Transport 항목 | 대응 |
| --- | --- |
| `listPanes()` | `GET /api/panes` |
| `readKeybindings()` | `GET /api/keybindings`; `text`의 값 또는 요청 오류 |
| `attach()` / `Stream.output` | WebSocket의 첫 `attach` 또는 `take-over`; `snapshot` 뒤 `pty-data`; 데이터는 Base64에서 `Uint8Array`로 변환 |
| `Stream.inputReady` | `input-ready`에서 `true`, 그 전에 스트림이 끝나면 `false` |
| `Stream.write` / `Stream.sendKeys` | `input` / `send-keys`; 각 Promise는 일치하는 `input-accepted`로 완료, `error`나 종료 시 거부 |
| `Stream.resize` / `Stream.ack` / `Stream.close` | `resize` / `pty-ack` / `detach` |
| `Stream.ended` | `pty-exit.reason` 및 Close 코드에서 `StreamEnd` 값으로 변환 |
