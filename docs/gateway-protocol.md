# beardr 웹 게이트웨이 프로토콜

이 문서는 `beardr-gateway`와 브라우저의 WebSocket Transport 사이의 계약을 정의한다. [`docs/plan.ko.md`](plan.ko.md)의 웹 경로와 [`frontend/src/transport.ts`](../frontend/src/transport.ts)의 인터페이스를 구현한다.

## 시작과 인증

1. herdr 플러그인 `io.github.zerodice0.beardr`를 설치하면 `target/beardr-install/current`에 `beardr-gateway`와 `frontend/dist`가 한 묶음으로 놓인다. herdr가 시작할 때 `beardr-gateway start`를 실행한다. 이미 해당 게이트웨이가 동작한다면 그대로 둔다. `start`와 `status`는 실행 중인 바이너리의 SHA-256 지문이 현재 바이너리와 다르거나 실행 중인 버전의 지문을 알 수 없으면 `stop` 후 `start`하라고 안내한다. 현재 바이너리의 지문을 읽지 못하면 비교할 수 없다고 안내하되 실행 중인 게이트웨이는 그대로 둔다. `terminal attach`의 출력 형식은 herdr 0.9.x를 기준으로 하므로, 시작할 때 `herdr --version`에서 0.9.x를 확인할 수 없으면 로그와 `status`에 경고를 남긴다. `start`, `stop`, `status`는 플러그인 동작이나 같은 이름의 CLI 명령으로도 실행할 수 있다. `run`은 포그라운드에서 실행한다. `stop`은 attach 하위 프로세스의 종료 시간(최대 3초)을 고려해 제어 소켓이 사라지기를 최대 4초 기다린다.
2. herdr의 **beardr: Phone setup**과 대화형 터미널의 `beardr-gateway phone`은 Tailscale 연결, HTTPS 인증서 사용 여부, 기존 매핑과 빈 Serve 포트를 점검한다. 아래의 CLI 모드를 제외하면 LocalAPI Unix 소켓을 쓴다. 기존 경로가 없으면 추가할 주소와 대상을 보여 주고 `yes`를 받은 다음에만 설정을 바꾼다. 변경 권한은 설정을 쓰지 않는 LocalAPI 요청으로 먼저 확인하며, Unix 소켓을 연결할 최종 권한은 실제 적용 때 Tailscale이 검사한다. 적용에는 이전 설정의 ETag를 `If-Match`로 보낸다. 충돌한 설정, 다른 대상을 가리키는 리스너 및 다른 서비스의 설정은 덮어쓰지 않는다. 현재 게이트웨이를 Funnel로 공개하는 설정은 거부한다. 기존 경로는 그대로 사용한다. 새 경로와 기존 경로 모두 LocalAPI가 알려 준 노드 IP로 직접 연결하고, 원래 호스트 이름으로 TLS 인증서를 검증한다. HTTPS의 `/api/build?probe=` 응답이 로컬 프런트엔드 빌드와 일치하고 해당 인스턴스의 제어 소켓이 발급한 일회용 응답 값도 맞아야 QR이나 코드를 보여 준다. 실행 중인 게이트웨이의 빌드가 다르면 HTTPS 확인을 시도하지 않고 현재 빌드로 다시 시작할 명령을 안내한다. HTTPS 확인은 최대 약 1분 동안 재시도하며, 첫 인증서 발급에는 더 걸릴 수 있다. 게이트웨이를 중지해도 Serve 설정은 남는다.
3. 기존 Unix 모드에서 게이트웨이는 `unix:/…/http.sock`을 제공한다. Tailscale 1.104.7의 `tailscale serve --help`가 이 대상 형식을 지원한다. 이 모드에서 게이트웨이의 백엔드는 네트워크 포트에서 수신하지 않는다. Unix 소켓 디렉터리는 `0700`, 소켓은 `0600`이고 게이트웨이는 커널이 보고한 접속자의 UID가 tailscaled UID와 일치하는지 확인한다. 기본값이며 권장하는 구성은 root 권한의 `tailscaled`다. 리스너는 UID 검사를 통과한 연결의 요청에 `Tailscale` 출처를 붙인다. 이 출처에서만 `X-Forwarded-*`와 `Tailscale-*`를 확인하거나 LocalAPI `whois`에 전달 주소를 넘길 수 있다. 출처가 없는 요청은 전달 헤더의 값과 무관하게 401로 거부한다. Tailscale 경로에서도 Funnel은 거부하고 `Tailscale-User-*` 헤더는 신원 확인에 쓰지 않는다.
4. Tailscale 소유자 자동 인증은 신규 설치와 기존 설치의 업데이트에서 모두 기본으로 꺼져 있다. 꺼져 있으면 같은 Tailscale 계정의 노드도 QR 또는 코드로 페어링해야 한다. 기기 쿠키가 없으면 보호된 요청에서 `whois`도 부르지 않는다. 페어링하거나 쿠키를 검증할 때는 Serve가 넘긴 IP로 LocalAPI `whois`를 호출하여 원격 노드와 사용자 ID를 확인하되, 로컬 노드의 소유자와 비교하지 않는다. 신원을 확인하지 못하면 거부한다.
5. Unix 모드에서는 호스트의 `beardr-gateway owner-auth enable` 경고를 읽고 `yes`를 입력하면 이전 소유자 판정을 쓴다. 양쪽 노드에 태그가 없고 원격 노드의 `PrimaryRoutes`가 비어 있으며 같은 사용자가 소유한 별도의 노드일 때만 자동으로 인증한다. `Self`와 StableID 또는 IP가 같은 피어는 해당하지 않는다. 신원 조회 한 번에 LocalAPI `whois`와 `status`를 각각 최대 한 번 호출한다. 주인으로 자동 인증할 수 없는 피어를 판정할 때만 `Self`를 2초간 재사용한다. 자동 인증 가능성이 있으면 항상 `status`를 다시 조회하므로 `Self`의 ID나 IP가 바뀌어도 캐시만으로는 자동 인증하지 않는다. Serve가 전달한 IP 하나당 최대 4건을 동시에 처리하고, 토큰 버킷은 최대 16건을 담으며 초당 8건을 보충한다. 여러 IP가 몰릴 때를 대비해 전체 상한도 둔다(동시 64건, 최대 256건, 초당 128건 보충).
6. `owner-auth status`, `status`, `doctor` 및 웹 설정에 현재 상태를 표시한다. 제어 소켓은 게이트웨이와 같은 UID의 프로세스만 받는다. `yes` 입력은 CLI에서 실수를 막는 확인 절차이며 보안 경계는 아니다. 같은 UID로 실행되는 프로세스는 확인 없이 제어 소켓으로 설정을 바꿀 수 있다. 게이트웨이는 `owner-auth.json`(권한 `0600`)과 상위 디렉터리를 동기화한 뒤 자동 인증을 켠다. 끌 때는 실행 중인 정책과 연결에 먼저 반영하고, 저장에 실패하면 재시작 시 다시 켜질 수 있다고 경고한다. 이 경우 상태 디렉터리를 고치고 재시작 전에 `owner-auth disable`을 다시 실행한다. 설정이 없거나 유효하지 않으면 꺼진다. `owner-auth disable`은 재시작 없이 자동 인증으로 열린 터미널·그래픽 WebSocket을 `1008 unauthenticated`로 닫고, 해당 인증으로 발급된 업로드 토큰을 무효로 한다. 페어링된 기기로 인증한 연결은 유지한다.
7. QR은 `https://<host>/#pair=<secret>` 형식이며, 비밀은 난수 192비트를 패딩 없이 base64url로 인코딩한 32자 문자열이다. 비밀은 URL 조각에 있으므로 최초 탐색 요청이나 Referer에 실리지 않는다. 프런트엔드는 조각을 주소 표시줄에서 지우고, `/api/session`이 401일 때만 페어링 요청의 본문으로 보낸다. QR 비밀은 발급 후 10분이 지나거나 새 QR을 발급하거나 페어링에 한 번 성공하면 무효가 된다. herdr의 **beardr: Phone setup**에서 Enter로 창을 닫아도 해당 QR 비밀을 폐기한다. 6자리 숫자가 든 이전 QR은 더 이상 사용할 수 없다.
8. 숫자 6자리인 직접 입력 코드는 **beardr: Phone setup**에서 `code`를 입력하거나 `beardr-gateway phone --code`를 실행할 때만 발급한다. 발급 후 10분이 지나거나 새 직접 입력 코드를 발급하거나 한 번 사용하거나 5회 틀리면 코드가 폐기된다. 코드가 틀릴 때마다 해당 IP의 대기 시간이 1초부터 지수적으로 늘고 60초에서 멈춘다. 모든 IP에서 최근 10분 동안 50회 실패하면 직접 입력 시도를 잠시 제한한다. 이 제한과 코드의 폐기는 QR 페어링에 영향을 주지 않는다. 두 방법 모두 Tailscale 신원 조회 한도는 적용받는다. 기존에 등록한 기기의 쿠키는 이 변경으로 무효가 되지 않는다. Ovis의 6자리 코드 표기(선행 0, 표시용 구분자 허용) 및 쿠키 속성(`HttpOnly`, `SameSite=Strict`, 수명 31,536,000초)을 따른다. 여기서는 HTTPS가 필수이므로 `Secure`, `Path=/`, `__Host-` 접두어를 항상 쓴다. 쿠키 토큰 원문은 디스크에 저장하지 않는다. 쿠키는 페어링 당시의 노드 StableID와 사용자 ID에 묶인다. 두 값이 같으면 IP가 바뀌어도 유효하다. 이 정보가 없는 이전 버전의 기기 기록으로는 인증할 수 없으므로 다시 페어링해야 한다. 기기를 해지하면 이후의 인증이 거부되며 열린 WebSocket도 종료된다.
9. QR 비밀과 직접 입력 코드는 발급한 접속 경로와 HTTPS 주소에 묶인다. 같은 주소에서 웹 또는 앱 중 하나에만 사용할 수 있으며, 어느 쪽에서든 페어링에 성공하면 다시 쓸 수 없다.
10. 웹의 변경 요청과 WebSocket 업그레이드는 해당 경로의 HTTPS 주소와 정확히 일치하는 `Origin`이 필요하다. 보안 헤더에는 `script-src 'self' 'wasm-unsafe-eval'`, `object-src 'none'`, `frame-ancestors 'none'`이 포함된다. 앱은 [앱 인증 프로필](app-auth.ko.md)을 따르며 브라우저 쿠키나 `Origin`을 섞어 보내지 않는다.

`BEARDR_HTTPS_PORT`를 지정하지 않으면 모든 후보에서 현재 게이트웨이를 가리키는 경로를 먼저 찾는다. 현재 경로가 없고 후보 포트의 대상이 기본 상태 경로 형식(`…/.beardr-<16진수 12자>/http.sock`)의 다른 Unix 소켓이면, 해당 소켓이 이미 사라졌더라도 이전 beardr 경로로 보고 멈춘다. 그 형식에 맞지 않는 Unix 소켓은 다른 서비스와 구별할 수 없으므로, 이미 사용 중인 포트로 보고 건너뛴다. `BEARDR_STATE_DIR`로 임의 경로를 사용했던 경우에도 기존 리스너를 덮어쓰지 않는다. 포트를 명시했으면 그 포트만 검사하고, 사용 중이면 이유를 보여 준다.

설정은 `$(herdr plugin config-dir io.github.zerodice0.beardr)/env`에 `KEY=value`로 작성한다. 셸 문법이나 변수 치환은 실행하지 않는다. 환경 변수가 파일보다 우선한다.

| 설정 | 기본값 및 용도 |
| --- | --- |
| `BEARDR_HTTPS_PORT` | 지정하면 해당 포트만 사용한다. 지정하지 않으면 기존 beardr 경로를 재사용하거나, 기존 Serve 설정과 겹치지 않는 포트를 `443`, `8443`, `10000` 순으로 고른다. |
| `BEARDR_TAILSCALED_SOCKET` | Linux/WSL: `/run/tailscale/tailscaled.sock`, macOS: `/var/run/tailscaled.socket`. 기본 경로가 없고 이 변수를 지정하지 않았을 때만 공식 CLI를 찾는다. |
| `BEARDR_TAILSCALED_UID` | `0`. 요청을 보낼 수 있는 Unix 소켓 피어의 UID. root 또는 게이트웨이 실행 계정이 아닌 데몬은 기본 소켓 권한으로 접속할 수 없다. 동일 UID 구성은 동일 사용자 프로세스를 신뢰한다. |
| `BEARDR_HERDR_SOCKET` | 현재 herdr 플러그인이 넘긴 `HERDR_SOCKET_PATH`. 둘 중 하나는 대상 서버 소켓의 절대 경로를 제공해야 한다. `/tmp/herdr.sock`으로 대체하지 않는다. 심볼릭 링크를 거부하고 실제 Unix 소켓의 소유자와 RPC 연결 상대의 UID가 현재 계정인지 확인한다. |
| `BEARDR_HERDR_BIN` | `HERDR_BIN_PATH`, 없으면 `herdr`. `terminal attach`에 쓸 실행 파일이다. |
| `BEARDR_LOCAL_PAGES` | 기본값은 미설정(꺼짐)이다. 게이트웨이 PC에서 허용하는 HTTP 포트와 별도로 준비한 Tailscale Serve HTTPS 포트를 `5173:8443,3000:10000`처럼 짝지어 적는다. |
| `BEARDR_ALLOWED_MACHINES` | 기본값은 빈 목록이다. 쉼표로 구분한 herdr 저장 머신의 프로필 ID만 웹에 공유한다. 아래 설정 절차를 참고한다. |
| `BEARDR_HOST_LABEL` | 시스템 호스트 이름의 첫 `.` 앞부분. 호스트 이름을 읽지 못하면 `localhost`. pane 목록과 상단 바에 표시할 이 PC의 이름이다. 저장 머신은 herdr 머신 라벨을 쓴다. |
| `BEARDR_STATE_DIR` | 설정하면 소켓과 기기 목록을 지정한 절대 경로에 모두 둔다. 디렉터리와 부모 경로는 아래의 소유권·권한 조건을 충족해야 한다. |
| `BEARDR_DIST_DIR` | 설치한 실행 파일과 같은 묶음의 `frontend/dist`. 저장소에서 Cargo로 직접 빌드한 실행 파일은 플러그인 루트의 `frontend/dist`를 쓴다. |
| `PI_CODING_AGENT_DIR` | `$HOME/.pi/agent`. |

### 게이트웨이 PC에서 실행한 개발 페이지 열기

1. Tailscale Serve가 Unix 소켓 `http.sock`으로 터미널을 제공하는지 확인한다. 예를 들어 터미널이 443을 사용하고 개발 서버가 `http://localhost:5173`에서 실행 중이면 `env`에 `BEARDR_LOCAL_PAGES=5173:8443`을 넣고 게이트웨이를 다시 시작한다. 개발 서버마다 사용하지 않는 HTTPS 포트를 하나씩 할당한다. 관리 도구나 GET 요청만으로 설정이 바뀌는 서비스는 허용하지 않는다.
2. `tailscale serve status`에서 해당 포트가 비어 있는지 먼저 확인한다. 터미널용 `http.sock`과 같은 디렉터리의 `pages.sock`으로 별도 HTTPS 주소를 연결한다. 예: `tailscale serve --bg --https=8443 unix:/절대/상태/경로/pages.sock`. 두 주소 모두 `/` 핸들러 하나만 쓰고 Funnel은 켜지 않는다. 동일한 호스트 이름에서는 포트가 달라도 브라우저가 쿠키를 함께 보내므로 다른 서비스나 개발 서버를 이 주소에 직접 연결하지 않는다.
3. 웹이나 Android에서 이 PC의 터미널에 표시된 `http://localhost:5173/…` 링크를 누르면 브라우저에서 별도 주소가 열린다. `127.0.0.1`과 `[::1]`도 지원한다. 다른 머신의 pane, LAN, 사용자 도메인, Serve CLI의 TCP 경로는 지원하지 않는다. 사용을 중단하려면 해당 Serve 매핑만 해제하고 환경 설정에서 항목을 지운 뒤 게이트웨이를 다시 시작한다.

인증된 클라이언트가 `POST /api/local-page`에 `{"hostId":"local","port":5173}`을 보내면 게이트웨이가 두 Serve 설정과 허용 목록을 확인한 뒤 `port`와 30초짜리 일회용 `ticket`을 반환한다. 웹은 동일 출처, 앱은 JSON 본문 서명을 확인한다. 브라우저가 `/.beardr/open`에서 URL 프래그먼트를 지우고 티켓을 교환하면 같은 Tailscale 노드와 IP, 해당 HTTPS 주소에서만 쓸 수 있는 15분짜리 HttpOnly 쿠키를 받는다. 기존 권한을 취소하거나 게이트웨이를 재시작하면 이 쿠키로 접근할 수 없다.

개발 서버로는 루프백 HTTP GET·HEAD 요청의 경로와 쿼리만 보낸다. 터미널이나 페이지의 쿠키, 인증 정보, 전달 헤더는 보내지 않는다. 응답은 상태, Content-Type과 최대 16 MiB의 본문만 전달한다. 리디렉션, WebSocket, 서비스 워커, 다른 출처의 리소스는 지원하지 않으므로 일부 앱은 실시간 갱신이나 로그인이 작동하지 않을 수 있다.

### Tailscale Serve CLI와 루프백 TCP

| 경로 | 수신 경로를 정하는 근거 | 요청 인증 |
| --- | --- | --- |
| Tailscale Serve (Unix) | 기본 또는 명시된 LocalAPI Unix 소켓을 사용한다. 별도의 HTTP Unix 소켓에서 연결 상대 UID를 확인한다. | LocalAPI `whois`와 노드에 묶인 페어링을 쓴다. 이 경로에만 선택적으로 소유자 자동 인증을 켤 수 있다. |
| Tailscale Serve (CLI) | macOS에서만 기본 LocalAPI 소켓이 없고 명시 소켓도 없을 때 소유권과 권한을 검증한 CLI를 찾는다. 전용 `127.0.0.1` 리스너에서 들어온 요청만 이 경로로 분류한다. | QR·코드로 등록한 웹 쿠키 또는 앱 토큰·서명만 쓴다. `whois`와 소유자 자동 인증을 쓰지 않는다. |
| 사용자 도메인 (Proxy) | 설정한 Proxy 전용 Unix 또는 루프백 TCP 리스너에서 들어온 요청만 분류한다. | 이 Proxy의 HTTPS 주소에 묶인 웹 쿠키 또는 앱 토큰·서명을 쓴다. |
| LAN | 전용 사설 IPv4 TLS 리스너에서 들어온 요청만 분류한다. | LAN에서 등록한 앱 토큰·서명과 TLS 키 지문을 쓴다. 웹은 지원하지 않는다. |

- 검사에서 macOS의 `root:admin`(gid 80) 소유 디렉터리는 그룹 쓰기를 허용한다. 실행 파일, 다른 소유자나 그룹, 또는 기타 사용자 쓰기에는 이 예외를 적용하지 않는다. 신뢰할 CLI가 없고 저장된 CLI 설정도 없으면 기존 LocalAPI의 설치·연결 안내를 쓴다. 저장된 설정이 있으면 CLI 리스너를 열지 않고 이유를 알린다.
- CLI 모드는 `tailscale status --json`에서 동작 상태와 자기 MagicDNS 이름을, `tailscale serve status --json`에서 현재 설정을 읽는다. 저장된 대상을 가리키는 기존 매핑을 재사용한다. 새 경로가 필요하면 후보 또는 `BEARDR_HTTPS_PORT` 규칙에 따라 정한 HTTPS 주소와 TCP 대상을 보여 주고, `yes` 뒤에만 `tailscale serve --bg --https=<포트> http://127.0.0.1:<백엔드 포트>`를 실행한다. 변경 직전에 설정을 다시 읽고, 변경 후에는 승인한 매핑만 추가됐는지 확인한다. CLI에는 Unix LocalAPI의 ETag와 같은 조건부 쓰기가 없으므로, 같은 포트에서 다른 설정 작업을 동시에 실행하지 않는다. 해당 포트의 Funnel을 거부한다.
- `Tailscale-*`, `X-Forwarded-*`, `Forwarded`는 신원 확인에 쓰지 않고 제거한다. 단, `Tailscale-Funnel-Request`가 있으면 거부한다. `Host`, 웹 `Origin`이 있는 경우 그 값, 앱 `Beardr-Origin`은 선택한 `https://<MagicDNS 이름>[:포트]`에 정확히 일치해야 한다. 웹 변경과 WebSocket 요청에는 계속 `Origin`이 필요하다.
- 백엔드 포트와 공개 주소는 상태 디렉터리의 `serve-cli.json`에 저장한다. 게이트웨이는 다른 포트나 인터페이스로 우회하지 않는다. 시작할 때 포트가 점유되어 있으면 최대 90초 동안 저장된 포트만 다시 열어 본다. 리스너를 열지 못한 동안에도 Serve 매핑은 그대로이므로, 해당 공개 주소로 접속하지 않는다. 게이트웨이가 포트를 열었을 때도 같은 호스트의 다른 프로그램이 접근할 수 있지만, 이 경로에서 발급한 페어링 비밀이나 기기 자격 증명 없이는 보호된 기능을 쓸 수 없다. 발급 경로가 다른 등록과 토큰은 다시 페어링해야 한다.
- 이 TCP 경로는 다른 로컬 사용자가 없는 Mac에서만 사용한다. 비정상 종료, 재부팅, 중지 또는 바인딩 실패로 게이트웨이가 리스너를 열지 못한 동안 다른 프로그램이 포트를 차지하면, Serve가 해당 프로그램에 웹 세션 쿠키를 전달할 수 있다. 게이트웨이를 중지하거나 재시작하기 전에 `tailscale serve status`로 대상을 확인하고 해당 HTTPS 포트에만 `tailscale serve --https=<포트> off`를 실행한다. 쿠키 유출이 의심되면 경로를 끄고 기기를 해지한다. 여러 사용자가 쓰는 Mac에서는 웹 대신 요청에 서명하는 beardr 앱을 권장한다.
- 저장된 포트를 바꾸거나 경로를 폐기하려면 위와 같이 Serve 포트를 끄고 게이트웨이를 중지한 뒤 `beardr-gateway serve-cli disable`을 실행한다. 이 명령은 저장된 HTTPS 포트가 더 이상 Serve에 쓰이지 않는지 확인하고 상태 파일만 지운다. 기존 기기 등록이나 다른 Serve 매핑은 그대로 둔다.

### 사용자 도메인과 리버스 프록시

- 기본으로 꺼져 있다. 호스트에서 `beardr-gateway proxy enable <https-origin> [--proxy-user <name|uid> | --tcp <port>]`를 실행하면 공개 주소와 수신 대상을 출력한다. 대화형 터미널에서 `yes`를 입력해야 제어 소켓으로 설정을 적용한다. `proxy status`는 주소와 대상을 출력하고, `proxy disable`은 설정을 끄고 이 경로의 연결을 닫는다. 웹 API로는 바꿀 수 없다.
- 기본은 별도 Unix 소켓 `<상태 디렉터리 이름>-proxy/http.sock`이다. 게이트웨이는 커널이 보고한 접속자 UID(리눅스의 `SO_PEERCRED`, macOS의 `getpeereid`)가 지정 값과 같을 때만 HTTP 연결을 받는다. `--proxy-user`를 생략하면 게이트웨이의 UID를 쓴다. 다른 UID를 쓰는 경우에만 소켓 디렉터리에 탐색 권한을 열고 소켓에 연결할 수 있게 한다. 원래의 비공개 상태 디렉터리 권한은 바꾸지 않는다. 프록시 사용자가 홈 등 상위 디렉터리를 탐색하지 못하면 `proxy status`와 `doctor`가 접근 가능한 보호된 상태 경로 또는 명시적 TCP 옵션을 안내한다. `--tcp <port>`는 127.0.0.1에만 열고, 로컬 프로세스의 UID를 제한하지 않는다.
- 업스트림은 평문 HTTP이며 사용자의 리버스 프록시가 HTTPS를 끝낸다. 프록시는 공개 `Host`와 원본 경로·쿼리, WebSocket 업그레이드를 보존해야 한다. 공개 인터넷에 노출할 경우 누구나 인증 엔드포인트에 접근할 수 있다. TLS를 끝내는 제3자는 키 입력과 터미널 출력을 읽거나 바꿀 수 있다.
- `Proxy`는 연결에서 지정한다. 이 경로에서는 `X-Forwarded-*`와 `Forwarded`를 지우고 읽지 않는다. `Tailscale-*`가 있으면 거부한다. LocalAPI `whois`나 소유자 자동 인증을 쓰지 않는다. `Host`와 웹 `Origin`, 앱 서명 값 `Beardr-Origin`은 설정한 HTTPS 공개 주소와 일치해야 한다. 앱은 다른 경로에서 받은 토큰을 사용할 수 없으며 다시 페어링해야 한다.
- 웹은 동일한 `__Host-beardr_device`의 `Secure`, `HttpOnly`, `SameSite=Strict` 쿠키를 사용한다. 쿠키는 노드 신원이 아닌 Proxy 공개 주소에 묶인다. 웹과 앱이 경로 안에서 페어링 코드의 재시도 및 전체 실패 한도를 공유한다. Proxy에서는 주소를 하나로 취급하며 Serve의 실패 한도에 영향을 주지 않는다. Web Push는 HTTPS와 페어링 쿠키로 등록한다.
- **Phone setup**에서 사용자 도메인 또는 Tailscale을 선택한다. `beardr-gateway phone --path proxy` 또는 `--path tailscale`로 명시할 수도 있다. 한 경로만 설정되어 있으면 `phone`은 그 경로를 선택한다. `--code`가 없으면 선택한 HTTPS 주소로 QR을 발급한다. 마법사와 `doctor`는 설정한 공개 주소에 인증서를 검증한 HTTPS 빌드 점검을 보내고, 다른 경로의 점검 키는 Proxy에서 사용할 수 없다.

### LAN (앱 전용)

- LAN은 기본으로 꺼져 있다. **Phone setup**에서 사설 IPv4를 고르거나 호스트에서 `beardr-gateway lan enable <사설 IPv4> [--port <포트>]`를 실행하고 `yes`로 확인하면, 같은 UID만 접속할 수 있는 제어 소켓을 통해 적용한다. 포트 기본값은 `8443`이다. 웹 API는 없다.
- LAN을 켤 때 주소·포트와 네트워크 정보를 상태 디렉터리의 `lan-restart.json`(`0600`)에 원자적으로 저장한다. 시작할 때 저장된 사설 IPv4가 같은 인터페이스에 있고, 넷마스크와 기본 IPv4 게이트웨이의 IP·MAC 주소도 같으면 기존 포트에서 LAN을 다시 켠다. 활성 기본 IPv4 경로는 하나여야 하며, 같은 인터페이스를 사용해야 한다. MAC은 Linux에서 netlink 이웃 테이블, macOS에서 `PF_ROUTE` sysctl의 ARP 테이블로 확인한다. Linux에서는 `REACHABLE` 또는 처음부터 `PERMANENT`인 항목만 인정하고, macOS에서는 만료된 항목을 제외한다. 확인할 수 있는 항목이 없으면 기본 게이트웨이에 빈 UDP 데이터그램을 한 번 보내고 최대 1.2초 동안 다시 조회한다. 네트워크를 확인할 수 없거나 값이 다르면 리스너를 열지 않는다. `lan status`, `doctor`, **Phone setup**의 LAN 화면에서 자동으로 켰는지, 꺼진 채로 두었다면 그 이유가 무엇인지 확인할 수 있다.
- 자동으로 켤 수 있는지는 게이트웨이가 시작할 때 한 번만 판단한다. 이때 Wi-Fi가 아직 연결되지 않았거나 포트를 열지 못하면 조건이 나중에 충족돼도 자동으로 켜지지 않으며, 이전 설정은 유지한다. macOS에서는 직전 연결의 `TIME_WAIT` 때문에 재시작 직후 포트가 사용 중일 수 있으므로 잠시 기다렸다가 다시 시도한다. `lan disable`은 연결을 끊고 저장된 설정을 지운다.
- 호스트에 할당된 RFC 1918 IPv4에만 TLS 1.3 리스너를 연다. IP SAN이 있는 자체 서명 인증서는 90일 동안 유효하며 30일마다 새로 만든다. `lan-key.der`(`0600`)를 재사용하므로 갱신이나 주소 변경으로 SPKI SHA-256 지문이 바뀌지 않는다.
- Linux는 `NETLINK_ROUTE`, macOS는 `PF_ROUTE`를 감시한다. 바인드한 인터페이스가 내려가거나, 처음에 켜져 있던 `RUNNING`(Linux에서는 `LOWER_UP`도 포함)이 꺼지거나, 바인드한 IPv4가 삭제됐다는 알림을 받으면 상태가 곧바로 복구되더라도 LAN을 끈다. 그 외 관련 알림은 최대 200ms 동안 모은 뒤 바인드한 IPv4가 여전히 같은 활성 인터페이스에 있는지, 기본 IPv4 경로의 인터페이스·게이트웨이가 같은지 비교한다. 무관한 인터페이스 이벤트는 무시한다. 같은 검사를 Linux에서는 1초마다(`getifaddrs`, `/proc/net/route`), macOS에서는 5초마다(`getifaddrs`, `/usr/sbin/netstat -rn -f inet`) 보조로 실행한다. 상태가 바뀌었거나 감시·확인에 실패하면 새 연결 수락을 중단하고 열려 있는 TLS와 두 WebSocket을 모두 닫으며, 저장된 재시작 설정을 지운다. 다시 켜려면 호스트에서 확인해야 한다.
- Wi-Fi가 로밍하더라도 링크 다운이나 주소 삭제 알림이 없고 주소·인터페이스·기본 게이트웨이가 그대로라면 네트워크 이동을 감지하지 못할 수 있다. 실행 중에는 SSID, 액세스 포인트, 게이트웨이 MAC 주소를 감시하지 않는다. 시작 시 읽는 MAC은 커널 이웃 테이블의 값이므로 네트워크 자체를 인증하지 않는다. Linux의 보조 검사는 정책 라우팅 테이블을 확인하지 않는다. macOS에서는 와일드카드 리스너와 겹쳐 바인드할 위험을 피하려고 `SO_REUSEADDR`를 사용하지 않는다. LAN을 끈 직후 같은 포트를 열지 못하면 잠시 기다렸다가 다시 시도한다.
- 전달 헤더(`Forwarded`, `X-Forwarded-*`, `Tailscale-*`), 브라우저의 `Origin`·쿠키, 서명 없는 일반 요청을 거부한다. `Host`와 서명에 포함한 `Beardr-Origin`은 현재 리스너 주소와 포트에 일치해야 한다. 이 경로에는 `whois`나 소유자 자동 인증이 없다. 토큰은 LAN 경로와 TLS 공개키 지문에 묶인다. 같은 키로 주소만 바꾼 경우 토큰을 쓸 수 있지만, 새 주소에서 다시 nonce를 받아야 한다.
- TLS 핸드셰이크와 HTTP 헤더는 각각 5초, 인증 전 요청 본문은 2초로 제한한다. 전체 연결은 최대 128개, 커널이 보고한 상대 IP당 최대 8개다. 여러 IP에서 연결을 열어 전체 TCP 한도를 채우면 등록된 기기도 새로 연결하거나 재접속하지 못할 수 있다. 이 TCP 한도와 별도로 페어링 요청과 현재 LAN 등록에 토큰이 일치하는 요청에는 다른 처리 한도를 적용한다. WebSocket 업그레이드 대기 몫(16개)은 해당 등록 토큰이 있는 요청에만 배정하며, 업그레이드 전에 서명과 nonce를 검증한다. 직접 입력 코드는 LAN 안에서만 IP별 재시도 및 전체 실패 한도를 적용한다. `phone --path lan`은 [앱 전용 QR](app-auth.ko.md#lan-qr-텍스트-형식)을, `phone --path lan --code`는 주소·지문·6자리 코드를 보여 준다.

### Android 푸시

Serve·Proxy·LAN의 `PUT`, `GET`, `DELETE /api/app/v1/push-registration`에는 [앱 서명 인증](app-auth.ko.md#6-android-푸시-권한-연결)이 필요하다. 웹 쿠키나 자동 소유자 인증으로는 사용할 수 없다. 앱에서 푸시를 켜기 전에는 등록하지 않는다.

| 메서드 | 요청과 성공 응답 |
| --- | --- |
| `PUT` | `application/json`으로 `registration_id`, `send_token`, `p256dh`, `auth`만 받는다. 기기와 호스트는 인증 행에서 정한다. 성공 및 동일 본문을 새 nonce로 제출한 경우 모두 204다. |
| `GET` | 본문 없이 요청한다. `state`는 `none`, `linked`, `needs_registration` 중 하나다. `linked`는 게이트웨이 저장을 뜻하며 전달 성공을 보장하지 않는다. 중계 응답으로 발신을 멈춘 동안에는 `{"state":"linked","retry_at":1800000060}`처럼 발신을 재개할 수 있는 시각(UTC Unix 초, 정수)을 함께 반환한다. 재등록할 필요는 없으며, 같은 본문으로 다시 `PUT`해도 대기가 풀리지 않는다. |
| `DELETE` | 본문 없이 요청한다. 발신을 끄고 중계 등록의 삭제를 예약한다. 연결이 없을 때도 204다. |

성공 응답에는 다음 앱 nonce가 포함될 수 있으며 푸시 비밀은 포함하지 않는다. 발신 토큰과 수신 인증 비밀은 계정 소유 `0700` 상태 디렉터리의 `app-push.json`(`0600`)에 보관한다. 연결 교체, 푸시 끄기, 기기 해지·만료로 제거된 등록은 중계가 204를 반환할 때까지 같은 파일의 정리 대기열에 둔다. 이미 시작한 발신은 취소할 수 없다. 예약한 알림과 재시도 암호문은 메모리에만 둔다.

중계 주소는 빌드할 때 `BEARDR_PUSH_RELAY_ORIGIN`에 넣는 경로 없는 HTTPS 오리진이다. 게이트웨이와 앱은 반드시 같은 Worker 오리진으로 빌드해야 한다. 다르면 재등록이 반복되어 등록 한도를 소진한다. 게이트웨이는 런타임 환경 변수나 플러그인 설정으로 이 주소를 바꿀 수 없으며 리디렉션을 따르지 않는다. 주소가 없거나 유효하지 않은 빌드는 서명 검증 뒤 503 `push_relay_unavailable`을 반환하고 `status`·`doctor`에 중계가 없는 빌드임을 표시한다. 릴리스 워크플로는 같은 이름의 GitHub Actions 저장소 변수에서 값을 주입한다. 소스 빌드에서는 `BEARDR_PUSH_RELAY_ORIGIN=<HTTPS 오리진> cargo build --locked --release -p beardr-gateway`로 주입한다. 배포할 중계가 없다면 값을 비워 둔다.

### 연결 진단

앱 서명으로 인증한 `GET /api/session`에 `Prefer: include-build-id`가 단일 값으로 들어 있을 때만 게이트웨이가 프런트엔드의 현재 `index.html`을 읽는다. 읽기에 성공하면 파일 바이트의 SHA-256을 계산해 최상위 `buildId`에 일반 `GET /api/build`의 `id`와 같은 소문자 16진수 64자리 값을 넣는다. 별도 쿼리나 캐시는 사용하지 않는다. 힌트가 없거나 값이 다르거나 중복되면, 또는 웹 요청이나 인증에 실패한 요청이면 세션 처리 과정에서 파일을 읽지 않는다. 이 힌트는 서명과 인증, 권한 판정에 쓰지 않는다.

구형 게이트웨이가 힌트를 무시하거나 현재 게이트웨이가 파일을 읽지 못하면 응답에 `buildId`가 없을 수 있다. 앱은 인증에 성공했고 필드가 없을 때만 서명된 `GET /api/build`로 버전을 확인한다. 필드가 있지만 문자열 형식이 맞지 않으면 버전 진단에 실패한다.

일반 `GET /api/build`는 `{"id":"…"}`를 반환한다. LAN 경로는 앱 서명 인증이 필요하고, Proxy와 Serve CLI 경로는 페어링 쿠키 또는 앱 서명 인증이 필요하다. 마법사와 `doctor`는 제어 소켓에서 조회 키와 응답 값을 따로 발급받고, 조회 키만 담아 `GET /api/build?probe=<조회 키>`를 요청한다. 발급 후 30초 이내에 한 번만 `{"id":"…","nonce":"…"}`를 반환한다. 모르는 키나 만료·사용된 키에는 404 `invalid_build_probe`를 반환한다.

호스트에서 `beardr-gateway doctor`를 실행하면 설정이나 Serve를 변경하지 않고 각 항목의 `ok` 또는 오류 코드와 해결 방법을 출력한다. 새 경로를 만들지 않고 포트 충돌과 Serve 변경 권한을 확인한다. 기존 경로가 있으면 마법사와 같은 HTTPS 요청도 보낸다. 현재 경로가 HTTPS 확인에 통과하면 Serve 변경 권한이 없어도 `warning`만 출력한다. 경고는 종료 코드에 영향을 주지 않는다. 실패가 없으면 종료 코드는 `0`, 하나라도 실패하면 `1`이다. LAN에서는 현재 사설 IPv4와 리스너 상태를 표시하고, 리스너가 켜져 있으면 제어 소켓에서 읽은 SPKI 지문으로 TLS 연결을 확인한다. 호스트의 이 점검이 성공해도 휴대전화에서 방화벽을 통과할 수 있는지는 보장하지 않는다. 마법사와 `doctor`가 쓰는 코드는 [연결 오류 코드](error-codes.md)에 정리한다.

### 저장 머신 공유

1. `beardr-gateway status` 또는 herdr의 **Status** 동작에서 저장 머신의 이름, 프로필 ID, 활성화 여부를 확인한다. `herdr machine list --json`에서도 ID를 확인할 수 있다.
2. 호스트에서 `beardr-gateway machines list`로 공유 상태와 준비 점검 결과를 보고, `beardr-gateway machines share <이름 또는 ID>`로 켠다. 켜기 직전에 "공유를 켜면 페어링된 모든 기기가 이 머신의 셸에 접근할 수 있다"는 경고와 `yes` 확인을 거친다. `unshare`로 끈다. 공유한 프로필 ID와 확인한 `{target, session}`을 게이트웨이 상태 디렉터리의 `machines.json`(실행 계정 소유 `0600`)에 저장하며, 파일과 상위 디렉터리를 동기화한다. 공유를 끄면 저장된 대상도 지운다. ID만 저장한 이전 `machines.json` 항목은 다시 확인할 때까지 공유하지 않는다. 이전의 플러그인 `env` `BEARDR_ALLOWED_MACHINES=<ID>,<ID>`도 별도 출처로 읽는다. 이 목록의 머신을 재승인해도 상태 파일에는 쓰지 않는다. 이 허용을 끄려면 목록에서 ID를 뺀다(프로세스 환경 변수로 주입했다면 게이트웨이도 다시 시작한다). 두 출처에 모두 있으면 CLI와 웹에 둘 다 표시되며, 환경 설정에서 ID를 뺀 뒤에는 독립적으로 저장된 공유만 그 공유의 확인값에 따라 유지된다.
   웹의 **설정 → 원격 머신**에서도 목록, 상태, 점검과 켜기·끄기를 할 수 있다. `GET /api/machines`는 기존 목록과 점검 결과만 반환하며 SSH를 실행하지 않는다. 웹은 `POST /api/machines/refresh`로 갱신하고, CLI에서는 `machines list`를 다시 실행한다. 자동 점검은 이미 공유한 머신에만 실행한다. 공유하지 않은 머신은 웹에서 직접 점검하거나 공유를 켤 때 점검한다. `readiness.status`는 `unchecked`, `pending`(대기 중 또는 점검 중), `ready`, `failed` 중 하나이며, 실패 시 `code`와 `help`도 반환한다. 결과는 20초 동안 재사용한다. 공유를 켜는 API는 `POST /api/machines/{id}/share`이며, 본문으로 `{ "confirmed": true, "destination": { "target": "…", "session": "…" } }`를 받는다. 확인한 목적지가 현재 프로필과 일치하는지 비교한 뒤 캐시 없이 새로 점검한다. `POST`(갱신, `/api/machines/{id}/check`, 공유)와 `DELETE /api/machines/{id}/share`는 기존 Origin 검사와 쿠키 규칙을 따른다. 켜기·끄기는 호스트에서 `beardr-gateway devices promote <기기 ID>`로 관리자 표시를 붙인 페어링 기기에만 연다. Tailscale 소유자 자동 인증만으로는 관리자가 아니다. 이 표시는 실수를 막는 장치이고 보안 경계가 아니다. 모든 페어링 기기는 이미 셸 권한이 있다. LAN·사용자 도메인 같은 노출 변경은 API로 열지 않는다.
   준비 점검은 SSH 비대화형 인증, 등록된 호스트 키, 호스트 OpenSSH 8.7 이상, 원격 herdr 0.9.5, 실행 중인 named session, Unix 소켓 전달 가능 여부를 확인한다. 점검은 동시에 두 건까지 실행한다. 자동 점검은 한 자리만 쓰므로 직접 점검이나 공유를 위한 자리가 남는다. 원격 환경 확인과 Unix 소켓 전달 확인은 최대 9초다. 카탈로그 조회와 `ssh -V`는 각각 최대 6초이며, 공유는 점검 뒤 카탈로그를 다시 확인한다. 연결 정리에도 짧은 시간이 더 걸릴 수 있다.
3. 게이트웨이를 실행하는 계정에서 해당 SSH 대상의 호스트 키를 미리 확인하고, 비대화형으로 인증할 수 있는 키나 에이전트를 설정한다. beardr는 호스트 키를 등록하거나 갱신하지 않고, 암호를 묻거나 SSH 에이전트·X11을 전달하지 않는다. 로컬 OpenSSH는 8.7 이상이어야 한다(`ForkAfterAuthentication`). `ssh://user@host:port` 대상도 허용하되 `/`와 `%`는 거부한다. 원격에 herdr 0.9.5(프로토콜 22)와 실행 중인 저장 프로필의 named session이 필요하다. 원격 명령은 로그인 셸(fish 등)의 문법과 무관하게 `/bin/sh -c`로 실행한다. herdr는 PATH, 그다음 `$HOME/.local/bin`, `$HOME/.linuxbrew/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, `/home/linuxbrew/.linuxbrew/bin`, mise·nix 경로의 고정 후보에서 찾고 찾은 절대 경로를 attach에도 쓴다. 원격 sshd는 `AllowStreamLocalForwarding`을 허용해야 하며, 마스터 하나가 attach마다 세션 채널을 쓰므로 `MaxSessions`(기본 10)가 부족하면 새 attach가 `machine_session_refused`로 끝난다. beardr는 원격 세션을 자동으로 시작하지 않는다.

저장 머신을 herdr에 추가하는 것만으로는 공유되지 않는다. CLI나 웹에서 공유를 끄면 접근 권한을 즉시 거두고 SSH 연결과 attach를 닫는다. 이전 허용 목록에서 ID를 빼거나 herdr에서 프로필을 비활성화·삭제한 경우에는 다음 정책 또는 카탈로그 갱신 때 적용한다. 게이트웨이는 env 파일과 머신 카탈로그를 5초마다 다시 읽는다. 잘못된 허용 목록은 아무것도 공유하지 않으며 `status`에 원인이 표시된다. 머신 카탈로그를 한 번 읽지 못하면 이전 카탈로그를 유지하고(허용 목록 축소는 즉시 반영), 연속 2회 실패하면 모든 원격 연결을 닫는다. `session.snapshot`이 한 번 실패하면 연결을 유지한 채 `stale`로 표시하고 새 attach만 막는다. 인증·호스트 키·OpenSSH 버전 오류는 사람이 고칠 때까지 재시도하지 않으므로, 고친 뒤 허용 목록을 갱신하거나 게이트웨이를 다시 시작한다. 같은 ID의 SSH 대상 또는 이름 있는 세션이 확인한 값과 달라지면 연결을 거부한다. 상태 파일에 저장한 공유는 게이트웨이를 다시 시작해도 보류 상태를 유지한다. 이전 허용 목록으로 공유한 머신은 실행 중의 SSH 대상과 세션을 함께 비교한다. 다시 시작하면 별도로 저장한 공유의 확인값이 있으면 그 값을, 없으면 처음 조회한 값을 기준으로 삼는다. 관리자 또는 호스트 사용자가 새 대상과 세션을 확인하고 공유를 다시 켜면 점검을 통과한 새 값으로 바꾼다. 이전 허용 목록으로 공유한 머신의 재승인은 현재 실행 중인 게이트웨이에만 적용한다. 실행 중인 게이트웨이의 `status`는 정책 오류와 머신별 상태를 보여 준다. env 파일은 게이트웨이 계정 소유 0600, 설정 디렉터리는 다른 사용자가 쓸 수 없어야 한다. 게이트웨이가 SIGKILL로 끝나 남은 SSH 마스터와 임시 디렉터리는 다음 시작 때 정리하며, Linux에서는 부모 종료 시 마스터도 종료된다. **페어링된 모든 기기가 허용한 머신을 볼 수 있으며, pane을 통해 해당 계정의 셸에 접근할 수 있다.** 호스트마다 별도의 기기 권한은 없다.

머신마다 사설 SSH ControlMaster 하나와 전달된 Unix API 소켓을 쓰며 attach는 같은 마스터의 별도 `ssh -tt` 채널로 연다. SSH 대상은 로컬 herdr 카탈로그에서만 읽고 문자열을 그대로 비교한다. SSH 별칭을 호스트 설정에서 바꿀 때는 해석된 주소·포트·사용자를 별도로 비교하지 않으므로 기존 공유에 미칠 영향을 먼저 확인한다. 브라우저가 보낸 터미널 ID는 herdr의 pane 목록을 찾을 때만 쓰고, 원격 명령은 검증한 세션 이름과 목록에서 확인한 터미널 ID로 만든다. 오류 응답에는 SSH 대상, 소켓 경로, SSH 표준 오류를 넣지 않는다.

### 저장 위치와 수명

- `http.sock`과 `ctl.sock`은 기본적으로 `$HOME/.beardr-<12자리 해시>`에 둔다. 해시의 입력은 플러그인 상태 경로이며, 직접 실행할 때는 herdr 소켓 경로를 쓴다. `XDG_RUNTIME_DIR`이나 `TMPDIR`을 쓰지 않으므로 로그인 세션이 끝나거나 실행 환경이 바뀌어도 경로는 같다. 상태 디렉터리는 현재 계정 소유의 `0700`으로 만들고 공유 쓰기 가능한 부모 바로 아래에는 만들지 않는다. Unix 소켓 경로 길이 제한을 넘으면 더 짧은 사설 절대 경로를 `BEARDR_STATE_DIR`로 지정한다.
- 중복 실행을 막는 잠금은 소켓 디렉터리와 별개로 `$HOME/.beardr-locks` 아래의 상태 경로별 디렉터리에 건다. 실행 중 소켓이 지워지거나 다른 소켓으로 바뀌면 250ms 간격으로 검사해 게이트웨이를 종료한다. 종료 중에도 잠금을 유지하며, 새 소켓은 다시 시작할 때 만든다. 기본 기기 목록은 플러그인의 `beardr-private` 또는 홈의 기본 상태 디렉터리에 둔다. `BEARDR_STATE_DIR`을 임시 경로로 지정하면 기기 기록도 함께 사라질 수 있다.
- 플러그인이 시작한 게이트웨이는 독립 프로세스다. herdr가 종료되면 attach는 끝나고 pane 조회는 실패하지만 게이트웨이와 Serve 설정은 남는다. 로컬 pane에는 게이트웨이를 시작한 herdr 소켓 하나만 사용한다. herdr의 여러 named session이 플러그인 상태 경로를 공유하면 첫 게이트웨이만 실행되고 이후 `start`는 그 게이트웨이를 유지한다. 여러 세션을 동시에 노출하려면 각 게이트웨이에 다른 `BEARDR_STATE_DIR`, `BEARDR_HERDR_SOCKET`, 그리고 충돌하지 않는 Serve HTTPS 포트를 지정한다.

## HTTP API

별도로 표시하지 않은 응답 본문은 JSON이다. 인증이 필요한 API를 인증 없이 쓰면 401과 `{"error":{"code":"unauthenticated"}}`를 돌려준다. 신원 조회 한도를 넘으면 LocalAPI를 호출하지 않고 429 `identity_rate_limited`와 `Retry-After: 1`을 반환한다. 웹은 세션을 조회하거나 첫 pane 목록을 불러올 때 이 오류를 받으면 `Retry-After`를 따르되 한 요청당 최대 두 번, 대기 시간 합계 3초 안에서만 다시 시도한다. 주기적인 목록 갱신이나 명령 전송에는 이 재시도를 적용하지 않는다. API 응답은 캐시하지 않는다. 정적 파일에는 페어링 화면도 포함되므로 Tailscale Serve로 접근한 기기에는 쿠키 없이 제공한다.

| 메서드·경로 | 요청과 성공 응답 |
| --- | --- |
| `GET /api/session` | `role`은 `owner`(자동 인증), `device`(페어링한 브라우저), `app_device`(서명 인증을 사용한 앱) 중 하나다. `device`와 `app_device`에는 `deviceId`가 포함된다. 웹 응답의 `ownerAutoAuth`와 `canManageDevices`는 각각 현재 설정과 기기 관리 권한을 나타내는 불리언 값이다. `canManageDevices`는 유효한 관리자 기기 쿠키가 있을 때만 `true`이며, `role`이 `owner`인 경우에도 같은 규칙을 적용한다. 인증에 성공한 모든 응답에는 지원 기능을 나타내는 최상위 문자열 배열 `capabilities`가 포함된다(예: `["attach-focus", "video-attach", "pane-close", "pane-close-programs", "herdr-commands", "herdr-keys", "pane-catalog", "pane-preview", "output-search"]`). 배열이나 항목이 없으면 미지원으로 처리하고, 모르는 항목은 무시한다. 미인증은 401. |
| `POST /api/devices/pair` | `{"secret":"<secret>","label":"Phone"}`(QR) 또는 `{"code":"012345","label":"Phone"}`(직접 입력). `label`은 선택이다. `secret`과 `code`를 모두 보내거나 둘 다 보내지 않으면 400 `invalid_pairing_credential`이다. 성공하면 204와 `Set-Cookie`를 반환한다. 무효인 QR 비밀은 401 `invalid_qr_secret`, 틀렸거나 만료된 직접 입력 코드는 401 `invalid_code`와 `error.attemptsRemaining`(0이면 새 코드 필요), 직접 입력 제한은 429 `rate_limited`와 `Retry-After`(초)로 응답한다. |
| `GET /api/devices` | 관리자 표시가 있는 웹 기기만 사용한다. 소유자 자동 인증만으로는 목록이나 해지 API를 쓸 수 없다. `{"devices":[{"id":"…","label":"Phone","createdAt":1750000000,"admin":false,"kind":"app","path":"tailscale","lastUsedAt":1750000000}]}`. `kind`는 `web` 또는 `app`이며, 현재 `path`는 `tailscale`이다. 앱에는 관리자 표시를 붙일 수 없다. `createdAt`과 앱에만 있는 `lastUsedAt`은 Unix 초다. |
| `DELETE /api/devices/{id}` | 목록과 같은 권한이 필요하다. 성공 204, 없는 기기 404. 호스트 CLI의 `devices list`와 `devices revoke <기기 ID>`로도 관리할 수 있다. |
| `GET /api/hosts` | 로컬과 허용된 저장 머신의 `[{"id":"…","label":"…","platform":"linux","status":"connected","updatedAt":1750000000,"stale":false}]`. `status`는 로컬의 `local`(로컬 herdr 목록 조회가 실패하면 `local_unavailable`) 또는 원격의 `connecting`, `connected`, `unavailable`, `auth_required`, `host_key_error`, `ssh_unsupported`, `herdr_missing`, `target_changed`, `incompatible`이다. `platform`은 확인 전, `updatedAt`은 원격 목록을 읽기 전 `null`이다. `updatedAt`은 마지막 조회 성공 시각(Unix 초)이다. |
| `GET /api/panes` | `PaneInfo[]`. 예: `[{"paneId":"w1:p1","terminalId":"term-1","label":"🟧 [main] orange-beaver","host":{"id":"local","label":"devbox","platform":"linux"},"workspace":{"id":"w1","label":"beardr","number":1,"agentStatus":"working"},"tab":{"id":"w1:t1","label":"1","number":1},"agent":"pi","agentStatus":"working","summary":"Running tests","color":"orange"}]`. herdr 사이드바와 같은 이름을 쓴다. `label`은 pane 이름(rename), `display_agent`, 터미널 제목, `agent`, pane ID 순으로 처음 있는 값이다. `workspace`·`tab`의 `number`(1–9999)와 `agentStatus`(`working`, `blocked`, `done`, `idle`, 탭에는 없음), pane의 `agent`, `agentStatus`, `summary`, `color`는 값이 있을 때만 포함한다. herdr의 `unknown` 상태는 생략한다. `summary`는 현재 상태의 `state_labels` 값, 없으면 `tokens.summary`다. `color`는 `tokens.color` 중 `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `cyan`, `magenta`만 넘긴다. 이름과 요약은 pane 출력에서 올 수 있으므로 게이트웨이가 제어 문자와 방향 재정의 문자를 지우고 공백을 하나로 줄인 뒤 이름은 80자, 요약은 160자로 자른다. 브라우저도 같은 정리를 한 번 더 하고 텍스트로만 표시한다. 상태와 요약은 목록을 다시 읽을 때 갱신된다(저장 머신이 있으면 5초마다, 없으면 탭이 다시 보일 때). 원격 ID는 `ssh:<profile-id>`이며 원격 pane은 마지막 성공 목록을 사용한다. `stale: true`인 머신의 pane은 새로 attach할 수 없다. |
| `GET /api/catalog` | `{"panes":PaneInfo[],"hosts":HostStatus[]}`. 두 배열은 `GET /api/panes`, `GET /api/hosts`와 같은 형식이며, 한 번의 호출로 로컬 목록, 원격 캐시의 pane과 호스트 상태를 함께 읽는다. 원격 pane과 호스트 상태는 한 번에 같은 캐시에서 읽으므로 서로 어긋나지 않는다. 쿼리는 없다(앱은 쿼리가 붙은 요청을 서명할 수 없고 400을 받는다. 웹 경로는 쿼리를 무시한다). **로컬 herdr 목록이 실패해도 200**이며, 그때 `hosts[0].status`는 `local_unavailable`이고 `panes`는 원격 pane만(원격이 없으면 빈 배열) 담는다. 이것이 `GET /api/panes`와 다른 점이다. 그쪽은 로컬 실패에 원격 호스트가 없으면 503 `herdr_unavailable`을 돌려준다. 인증 규칙은 `/api/panes`와 같다. `capabilities`에 `pane-catalog`가 있을 때만 호출하고, 없으면 `/api/panes`와 `/api/hosts`를 따로 호출한다. `/api/panes`와 `/api/hosts`의 경로·응답·오류는 그대로이며, `/api/catalog`와 `/api/panes`는 로컬 목록 실패 여부를 기억해 `/api/hosts`의 `local_unavailable` 판정에 쓴다. |
| `GET /api/app/v1/overview` | 서명된 활성 앱 기기만 읽는 공통 상태 조회다(위젯·통합 알림 같은 백그라운드 조회용). 응답은 `/api/catalog`와 같은 최상위 `panes`, `hosts`(내용과 `local_unavailable` 규칙도 같다)에 `gatewayId`, `gatewayPath`(`/api/session`과 같은 값), `observedUs`를 더한다. `observedUs`는 게이트웨이가 상태를 읽기 직전의 시각을 Unix epoch 이후 마이크로초 정수로 나타낸다(푸시 이벤트의 `changed_us`와 같은 단위이며, 로컬 herdr 목록은 이 시각 이후에 읽은 값이다. 원격 머신의 pane과 호스트 상태는 캐시이므로 `hosts[].updatedAt`과 `stale`을 따른다). 쿼리와 본문은 없고(쿼리는 400) 응답은 `Cache-Control: no-store`다. 웹 쿠키·소유자·기기 토큰, 서명이 없는 요청은 앱 경로 규칙에 따라 거부한다. 만료·해지된 기기는 `/api/catalog`와 같이 401로 거부하고 nonce는 한 번만 쓸 수 있다. `/api/catalog`와 달리 성공해도 기기의 마지막 사용 시각과 유휴 만료를 연장하지 않으며 `Beardr-Next-Nonce`도 붙이지 않는다. 앱 서명 세션의 `capabilities`에 `app-overview`가 있을 때만 호출한다. `gatewayId`를 알리지 못하는 등록(프록시 경로)에는 `app-overview`를 알리지 않으며, 그래도 호출하면 모르는 경로와 같은 `400 invalid_app_request`를 반환한다. 이 능력이 없는 구형 게이트웨이도 같은 400을 반환한다. |
| `GET /api/herdr/keys?hostId=…` | herdr 단축키 설정을 읽어 지원하는 명령만 정규화해서 돌려준다. 자세한 형식은 아래 「herdr 명령」을 참고한다. `capabilities`에 `herdr-keys`가 있을 때만 호출한다. |
| `GET /api/pane/preview?hostId=…&paneId=…&terminalId=…` | pane에 attach하지 않고 화면에 보이는 텍스트를 한 번 읽는다. `capabilities`에 `pane-preview`가 있을 때만 호출하며, pane 목록과 선택기에서 보이는 항목만 조회한다. 응답은 200 `{"text":"…"}`이다. `text`는 herdr `pane.read`의 `visible` 출력에서 ANSI와 제어 문자를 제거하고 끝의 12줄, 줄당 160자, 4 KiB 이내로 줄인 값이다. `paneId`와 `terminalId`가 herdr의 현재 대응과 다르면 409 `preview_target_changed`, pane이 없으면 404 `preview_target_not_found`다. 동시에 처리할 수 있는 조회는 6개이며 초과하면 429 `preview_busy`다. 이 요청은 입력권, 포커스, PTY 크기를 바꾸지 않고 pane을 볼 수 있는 모든 인증 기기가 사용할 수 있다. 앱은 `/api/pane/preview` 경로를 서명하고 쿼리는 위 세 항목만 허용한다. herdr의 `revision`은 화면이 바뀌어도 변하지 않는 경우가 있어 응답에 싣지 않는다. |
| `POST /api/herdr/command` | pane 기준으로 새 탭, 분할, 탭 이동, 이웃 pane 조회를 실행한다. 자세한 형식은 아래 「herdr 명령」을 참고한다. `capabilities`에 `herdr-commands`가 있을 때만 호출한다. |
| `POST /api/approval/preview` | pi 확장이 띄운 승인 요청의 도구와 전체 실행 내용, 검토 토큰을 읽는다. 아래 「승인 동작」을 참고한다. `capabilities`에 `approval-review`가 있을 때만 호출한다. |
| `POST /api/approval` | 내용을 읽은 요청에 승인 또는 거부를 전달한다. `reviewToken`이 필요하다. `capabilities`에 `approval-review`가 있을 때만 호출한다. |
| `GET /api/keybindings?hostId=local[&path=…]` | `{"text":"{}"}` 또는 파일이 없으면 `{"text":null}`. 기본값은 pi 에이전트 디렉터리의 `keybindings.json`. 절대 경로 및 `~/` 경로도 이 디렉터리 아래에서만 허용한다. 상대 경로는 디렉터리를 기준으로 해석한다. 원격은 경로를 지정하지 않으면 `{"text":null}`을 반환하고 경로를 지정하면 403 `remote_keybindings_unsupported`를 반환한다. 로컬은 `keybindings.json` 이름만 허용한다. pi 에이전트 디렉터리 자체는 현재 사용자 소유의 심볼릭 링크여도 되지만, 상위 경로 이동과 그 아래의 심볼릭 링크는 거부한다. |
| `POST /api/pane/image?hostId=…&terminalId=…` | `Content-Type: application/octet-stream`으로 원본 이미지(최대 32 MiB)를 보낸다. 영상(최대 200 MiB)을 보낼 때만 쿼리에 `&kind=video`를 붙인다. `X-Beardr-Image-Token`은 현재 입력권의 토큰이다. 성공하면 `{"path":"/…/.beardr/paste-20260101-000000-….png","usedFallback":false}`를 반환한다. |
| `GET /api/ws` | 인증 및 Origin 검사를 통과하면 WebSocket으로 업그레이드한다. 한 연결은 한 번의 attach를 맡는다. |
| `GET /api/graphics` | 인증 및 Origin 검사를 통과하면 로컬 또는 허용된 저장 머신 pane의 별도 그래픽 WebSocket으로 업그레이드한다. |

로컬과 원격 pane 모두 `agent`가 `pi`이고 herdr 상태가 `idle` 또는 `done`일 때 `team_state`가 `working`, `waiting`, `needs-you` 중 하나이면 pane의 `agentStatus`를 `working`으로 내려준다. 그 밖에는 herdr 상태를 그대로 쓴다. `blocked`는 바뀌지 않으며, 워크스페이스 상태에는 이 규칙을 적용하지 않는다. herdr의 `PaneInfo.tokens`에는 토큰을 보고한 `source`가 없다. 따라서 pi-team이 아닌 다른 출처에서 같은 이름과 값을 쓰면 그 pi pane의 완료 알림도 보류될 수 있다.

웹과 Android 푸시도 같은 상태를 기준으로 판단한다. 팀을 기다리는 pi가 턴을 끝내거나 다시 시작해도 유효 상태가 `working`인 동안에는 완료 알림을 예약하지 않는다. 팀 토큰이 `done`으로 바뀌거나 삭제되거나 pane의 에이전트가 pi가 아니게 되어 유효 상태가 `idle` 또는 `done`으로 돌아가면 완료 알림을 한 번 예약한다. `needs-you`가 herdr의 `blocked`보다 먼저 도착해도 완료 알림을 예약하지 않는다. herdr가 `blocked`를 보고하면 도착 순서와 관계없이 기존대로 입력 필요 알림을 예약한다. 질문을 해결한 뒤에는 팀 작업이 끝나야 완료 알림을 예약한다. 팀 토큰이 없는 pane의 기존 알림 조건은 그대로다.

### pane과 탭 닫기

`POST /api/close`는 터미널에 attach하지 않고 herdr의 pane이나 탭을 닫는다. `/api/session`의 `capabilities`에 `pane-close`가 있을 때만 닫기 UI를 표시하고 요청을 보낸다. 성공하면 204(본문 없음)를 반환한다.

- `Content-Type: application/json`, 본문은 최대 4 KiB다. 브라우저는 같은 HTTPS Origin에서 쿠키 또는 소유자 인증으로 요청한다. 앱은 기존 `beardr-app-http-v1` 프로필로 경로와 JSON 본문을 서명한다(쿼리와 이미지 토큰 없음).
- pane: `{"kind":"pane","hostId":"local","paneId":"w1:p1","terminalId":"term-1"}`
- 탭: `{"kind":"tab","hostId":"ssh:0123456789abcdef0123456789abcdef","tabId":"w1:t1","terminalIds":["term-1","term-2"]}`. `terminalIds`에는 사용자가 확인한 모든 pane의 `terminalId`를 중복 없이 넣는다. 순서는 상관없다.
- 입력이 허용되는 소유자, 페어링한 브라우저 및 앱 기기가 요청할 수 있다. 관리자 권한이나 attach 입력 토큰은 요구하지 않는다. 원격 호스트는 입력과 같은 공유 정책과 현재 연결 경로(`ssh:<profile-id>`)를 사용한다. 저장 머신을 공유한다는 것은 이 게이트웨이에서 입력할 수 있는 기기에 해당 머신의 닫기도 허용한다는 뜻이다.
- 게이트웨이는 대상 호스트의 최신 `session.snapshot`에서 pane의 ID와 터미널 ID가 일치하는지, 또는 탭의 현재 터미널 ID 집합이 확인 당시와 같은지 대조한다. ID가 재사용되거나 탭에 pane이 추가·제거·이동되어 대상이 바뀌면 닫지 않는다. 대조를 통과하면 `pane.close`(`pane_id`) 또는 `tab.close`(`tab_id`)를 호출한다. herdr 0.9.5는 조건부 닫기 RPC를 제공하지 않으므로 게이트웨이 밖에서 스냅샷 조회와 닫기 RPC 사이에 발생한 변경은 원자적으로 막을 수 없다.
- 요청이 잘못되면 400 `invalid_close_target`, 대상이 이미 없으면 404 `close_target_not_found`, 확인한 대상과 달라졌으면 409 `close_target_changed`를 반환한다. 요청한 범위를 넘어 worktree 그룹까지 닫힐 수 있는 경우에는 409 `close_requires_herdr`를 반환한다. herdr가 별도 확인을 요구하면 409 `close_confirmation_required`를 반환한다. 스냅샷을 읽지 못해 닫기 RPC를 보내지 않은 경우는 502 `close_snapshot_failed`로, 닫기 결과를 확인할 수 없는 경우는 기존 502 `herdr_close_failed`로 구분한다. 닫기 요청을 보내기 전의 원격 연결 오류는 기존 머신 오류를 쓴다. 실패한 닫기는 자동으로 재시도하지 않는다. 클라이언트는 목록을 다시 읽고, 대상이 달라졌다면 새로 확인한다.

#### 닫기 화면에 표시할 프로그램 이름

`pane-close-programs` capability가 있으면 `POST /api/close/preview`로 전경 프로그램 이름을 조회할 수 있다. 닫기와 같은 JSON 본문·인증·Origin 규칙을 적용한다. 앱은 `/api/close/preview` 경로를 서명한다. 이 요청은 pane이나 탭을 닫지 않는다.

- 대상 ID와 탭의 pane 구성을 스냅샷과 대조한 뒤 herdr의 `pane.process_info`를 호출한다. 응답은 200 `{"programs":{"term-1":"bash","term-2":"vim"}}`이며 키는 요청에서 확인한 `terminalId`다.
- 최대 16개 pane을 조회하며 프로그램 조회 시간은 총 1.5초로 제한한다. 이름이 하나로 확인되지 않거나 읽을 수 없으면 그 pane을 생략한다. 인자, 명령줄, 경로, PID는 반환하지 않는다. 이름은 조회 시점의 참고 정보이며 닫기 직전에 바뀔 수 있다.
- 클라이언트는 `PaneInfo.agent`를 우선 표시하고 이름을 알 수 없으면 프로그램 이름 없이 안내한다. capability가 없는 기존 게이트웨이에는 조회하지 않는다. 닫기 API의 성공 응답과 요청 형식은 그대로다.

### herdr 명령

터치와 키보드가 같은 herdr 명령을 쓰도록 하는 API다. 명령은 키 입력을 흉내 내지 않고 herdr 제어 API(`tab.create`, `pane.split`, `tab.list`, `pane.layout`, `pane.neighbor`)로 실행한다. 셸 명령이나 임의 RPC는 받지 않는다. 단축키 설정을 읽는 쪽(`keys`)과 명령을 실행하는 쪽(`command`)은 서로 독립적이며, 한쪽이 실패해도 다른 쪽은 쓸 수 있다.

#### 명령 실행: `POST /api/herdr/command`

`/api/session`의 `capabilities`에 `herdr-commands`가 있을 때만 요청을 보낸다. `Content-Type: application/json`, 본문은 최대 4 KiB다. 인증과 Origin 규칙은 `POST /api/close`와 같고, 앱은 `beardr-app-http-v1` 프로필로 경로와 JSON 본문을 서명한다(쿼리 없음). 입력이 허용되는 소유자, 페어링한 브라우저, 앱 기기가 요청할 수 있으며 관리자 권한이나 attach 입력 토큰은 요구하지 않는다. 원격 호스트(`ssh:<profile-id>`)도 같은 공유 정책과 현재 연결 경로를 쓴다.

모든 요청에 `command`, `hostId`, `paneId`, `terminalId`, `workspaceId`가 필요하다. 모르는 필드는 400이다. `tabId`는 받지 않는다. 각 ID는 비어 있지 않고 128바이트 이하이며 공백이나 제어 문자가 없어야 한다.

| `command` | 추가 필드 | herdr 호출 | 성공 응답 |
| --- | --- | --- | --- |
| `new-tab` | 없음 | `tab.create {workspace_id, focus:false}` | 새 탭의 루트 pane |
| `split` | `direction`: `right` 또는 `down` | `pane.split {target_pane_id, direction, focus:false}` | 새로 생긴 pane |
| `tab-step` | `delta`: `-1` 또는 `1` | `tab.list {workspace_id}`와 `pane.layout {pane_id}` | 이동한 탭에서 포커스된 pane |
| `pane-neighbor` | `direction`: `left`, `right`, `up`, `down` | `pane.neighbor {pane_id, direction}` | 이웃 pane |

- 성공하면 200과 `{"pane":{"paneId":"w1:p2","terminalId":"term-2","tabId":"w1:t2","workspaceId":"w1"}}`를 반환한다. 이동할 곳이 없으면 오류가 아니라 200과 `{"pane":null,"reason":"single_tab"}`(탭이 하나뿐일 때) 또는 `{"pane":null,"reason":"no_neighbor"}`를 반환한다.
- `split`의 대상 필드는 `target_pane_id`다. `pane_id`를 넣으면 herdr가 다른 pane을 나눈다. `pane-neighbor`는 반대로 `pane_id`를 쓴다. 게이트웨이는 `cwd`를 보내지 않으므로 새 pane의 작업 디렉터리는 herdr의 분할 기본 동작을 따른다.
- 모든 명령은 `focus:false`이거나 포커스를 바꾸지 않는 호출이다. herdr 서버의 전역 포커스는 바뀌지 않으므로, 새 pane으로 화면을 옮기는 일은 클라이언트가 응답의 `paneId`와 `terminalId`로 attach해서 처리한다.
- `tab-step`은 `tab.list` 배열 순서(`number` 값이 아니다)에서 요청한 pane의 탭 앞뒤로 이동하고, 양 끝에서는 반대쪽 끝으로 순환한다. 같은 워크스페이스의 탭만 대상이며 탭이 하나뿐이면 `single_tab`이다. 도착한 탭에서는 그 탭 자신의 `focused_pane_id`를 쓴다.
- 게이트웨이는 실행 전에 대상 호스트의 최신 `session.snapshot`에서 `paneId`가 존재하고, 그 `terminalId`와 `workspaceId`가 요청과 같은지 대조한다. 워크스페이스는 클라이언트의 값이 아니라 스냅샷의 실제 값으로 `tab.create`에 전달한다. herdr 0.9.5는 조건부 RPC를 제공하지 않으므로, 대조와 실행 사이에 생긴 변화는 원자적으로 막을 수 없다.
- `new-tab`과 `split`처럼 상태를 바꾸는 명령은 자동으로 재시도하지 않는다. 응답을 받지 못했거나 `herdr_command_failed`(502)이면 결과를 알 수 없으므로, 클라이언트는 `/api/panes`를 다시 읽고 확인한 뒤에 사용자가 다시 요청하게 해야 한다. 같은 호스트에서는 모든 명령을 한 번에 하나씩 실행한다. 원격은 명령 뒤에 pane 목록을 한 번 더 읽어 `/api/panes`가 바로 새 pane을 보여 주게 한다.
- 원격 호스트는 대조 뒤 연결 경로가 바뀌었는지 다시 확인한다. 바뀌었으면 명령을 보내지 않고 409 `command_target_changed`를 반환한다.

오류는 `{"error":{"code":"…"}}`이다.

| 상태 | `code` | 의미 |
| --- | --- | --- |
| 400 | `invalid_command` | 본문, 필드 조합, ID, 방향이나 `delta`가 잘못됐다. 쿼리가 붙은 경우도 같다. |
| 404 | `command_target_not_found` | pane이 스냅샷에 없거나 herdr가 `pane_not_found`로 답했다. |
| 409 | `command_target_changed` | `terminalId`나 `workspaceId`가 달라졌다. 탭이나 이웃 pane이 실행 중에 바뀐 경우, 원격 경로가 교체된 경우도 포함한다. |
| 502 | `command_snapshot_failed` | 스냅샷을 읽거나 해석하지 못해 아무것도 보내지 않았다. |
| 502 | `herdr_command_unsupported` | herdr가 요청의 메서드 이름을 해석하지 못해 아무것도 실행하지 않았다. herdr 0.9.5는 모르는 메서드에 `invalid_request` 코드와 ``invalid request: unknown variant `<메서드>`, expected one of …`` 메시지로 답하며, 게이트웨이는 이 메시지가 방금 보낸 메서드 이름을 가리킬 때만 이 코드로 바꾼다. 더 오래된 herdr 버전이 실제로 어떻게 답하는지는 확인하지 않았다. 클라이언트는 herdr 업데이트를 안내하고 명령을 다시 보내지 않는다. |
| 502 | `herdr_command_failed` | 그 밖의 거부(`invalid_request`만 있거나 다른 메시지 포함)나 응답을 해석할 수 없는 경우다. 명령이 실행됐는지 알 수 없으므로 자동으로 다시 보내지 않는다. |

그 밖의 인증, Origin, 머신 연결 오류는 기존 `POST /api/close`와 같은 코드를 쓴다. 알 수 없는 호스트는 404, 속도 제한은 429이다.

#### 터미널 출력 검색: `POST /api/pane/search`

`/api/session`의 `capabilities`에 `output-search`가 있을 때만 검색 UI를 표시하고 요청을 보낸다. 본문은 `Content-Type: application/json`이며 `{"hostId":"local","terminalId":"term-1","query":"error","source":"scrollback"}`처럼 보낸다. `source`는 생략할 수 있고 기본값은 `scrollback`이다. 알 수 없는 필드는 400으로 거부한다. 인증과 Origin 규칙은 `POST /api/close`와 같고, 앱은 `beardr-app-http-v1` 프로필로 경로와 JSON 본문을 서명한다(쿼리 없음).

- 읽기 전용이다. 게이트웨이는 `pane.get`(스크롤 범위)과 `pane.read`만 호출하며 pane을 스크롤하거나 입력을 보내거나 입력권을 바꾸지 않는다. 그래서 관찰자 연결과 입력권이 없는 클라이언트도 결과를 볼 수 있다. 터미널에 attach하지 않아도 된다.
- `scrollback`은 herdr `pane.read`의 `recent` 소스를 최대 1,000줄(herdr 0.9.5 상한) 읽는다. 이 소스는 현재 스크롤 위치의 영향을 받지 않는다. 화면 줄바꿈 단위의 표시 줄에서 대소문자를 구분하지 않는 부분 문자열로 찾고, 최신 줄부터 최대 100건을 반환한다. 검색어는 앞뒤 공백을 제거한 뒤 1–200자이며 제어 문자를 포함할 수 없다. 한 줄의 `text`는 240자로 줄인다.
- `viewport`는 `visible` 소스로 지금 화면에 보이는 줄만 읽는다. 이동한 뒤 결과 줄이 화면에 보이는지 확인할 때 쓴다. 이 소스의 항목에는 `fromBottom`과 `offsetFromBottom`이 없다.
- 응답 예: `{"source":"scrollback","matches":[{"row":990,"text":"build finished","fromBottom":9,"offsetFromBottom":0}],"total":1,"searchedRows":1000,"complete":false,"maxRows":1000,"scroll":{"offsetFromBottom":0,"maxOffsetFromBottom":90,"viewportRows":40}}`. `row`는 읽은 구간의 0부터 시작하는 줄 번호(오래된 줄이 앞)이고, `fromBottom`은 맨 아래 줄에서 떨어진 줄 수다. 출력이 계속 늘어도 하단 기준 값은 바뀌지 않는다. `offsetFromBottom`은 그 줄을 화면 가운데 근처에 두는 스크롤 값이며 `0..maxOffsetFromBottom`으로 보정한다. `total`은 100건 상한과 관계없는 전체 일치 수다.
- `complete`가 `false`이면 herdr가 `maxRows`보다 오래된 줄을 잘라 읽은 것이므로 그보다 오래된 출력은 검색하지 못했다는 뜻이다. 클라이언트는 이를 사용자에게 알려야 한다. 화면 지우기(`ESC[2J`) 이전 줄은 herdr가 반환하지 않는다.
- 이동은 검색과 별개다. 입력권이 있는 클라이언트만 위의 `scroll` `to` 메시지로 `offsetFromBottom`을 보낸다. 관찰자는 결과만 보고 이동하지 못한다. 이동 사이에 출력이 늘어나면 위치가 어긋날 수 있으므로 `viewport` 검색으로 확인할 수 있다.
- 오류: 400 `invalid_search`(검색어·ID·본문 형식), 404 `search_pane_not_found`(pane이 이미 없거나 읽는 도중 다른 터미널·연결로 바뀜), 502 `search_failed`(herdr 읽기 실패). 그 밖의 인증, Origin, 머신 연결 오류는 `POST /api/close`와 같은 코드를 쓰며 알 수 없는 호스트는 404, 속도 제한은 429다. 검색은 자동으로 재시도하지 않는다.

#### 단축키 설정: `GET /api/herdr/keys?hostId=…`

`/api/session`의 `capabilities`에 `herdr-keys`가 있을 때만 호출한다. 앱은 `beardr-app-http-v1` 프로필로 `hostId` 쿼리를 포함해 서명하며, 허용하는 쿼리 필드는 `hostId`뿐이다(`GET /api/keybindings`와 비슷하지만 `path`는 없다). 소유자와 페어링한 브라우저는 쿠키로 인증한다. `hostId`는 하나만 허용하며, 다른 쿼리 필드나 `hostId`의 중복은 400 `invalid_herdr_keys_request`다. 클라이언트는 같은 호스트에서 성공한 응답을 다시 쓰고, 호스트를 바꾸거나 사용자가 직접 새로고침할 때, 그리고 이전 조회가 실패했을 때만 다시 조회한다. 실패한 결과는 저장하지 않는다. 호스트에서 herdr 설정을 고친 내용은 이 새로고침이나 호스트 변경 뒤에 반영된다.

```json
{
  "source": "config",
  "prefix": {"mods": ["ctrl"], "key": "p"},
  "commands": [
    {"command": "new-tab", "prefix": true, "mods": ["shift"], "key": "t"},
    {"command": "new-tab", "prefix": true, "mods": [], "key": "ㅆ"},
    {"command": "split-right", "prefix": false, "mods": ["ctrl", "shift"], "key": "l"}
  ],
  "unsupported": []
}
```

- `source`는 `config`(설정 파일을 읽음), `defaults`(설정 파일이 없어 기본값), `unavailable` 중 하나다. `unavailable`이면 `prefix`는 `null`이고 `commands`는 빈 배열이다. 앱은 이 경우 단축키 안내를 하지 않고, 입력은 기존대로 터미널에 보낸다.
- `command`는 `new-tab`, `split-right`, `split-down`, `tab-prev`, `tab-next`, `pane-left`, `pane-down`, `pane-up`, `pane-right`, `goto`다. 이 가운데 `goto`는 에이전트 선택기로 연결하는 명령이며 `/api/herdr/command`로 실행하지 않는다. 같은 명령에 설정이 여러 개이면 항목이 여러 개 나온다. 호스트 설정에 한글 대체 키가 있으면 별도 항목으로 반환한다. 지원하지 않는 herdr 동작은 목록에 넣지 않으며, `unsupported`는 항상 빈 배열이다. 클라이언트는 모르는 `command`를 무시해야 한다.
- `prefix`가 `true`이면 접두 키를 누른 뒤 `mods`와 `key`를 입력한다. `false`이면 접두 키 없이 누르는 직접 단축키다. `mods`는 `ctrl`, `alt`, `shift`, `super` 중에서 이 순서로 중복 없이 나오고, `key`는 소문자 한 글자나 herdr 표기(`left`, `right`, `up`, `down`, `minus`, `tab`, `enter` 등)다.
- 비활성(빈 문자열이나 빈 배열)인 동작은 나오지 않는다. 충돌하거나 중복되어 herdr가 실행하지 않는 키도 나오지 않는다. 설정 파일에 키가 하나도 없으면 herdr 기본값을 쓴다.
- 게이트웨이는 시작할 때 **게이트웨이 프로세스의 환경 변수**를 기준으로 설정 경로를 정한다. herdr 서버를 다른 환경에서 실행했다면 응답에 담긴 접두키와 실제 접두키가 다를 수 있다. `HERDR_CONFIG_PATH`가 있으면 해당 경로를 쓰고, 값이 비어 있으면 다른 파일을 찾지 않고 기본 키를 쓴다. 이 변수가 없으면 `$XDG_CONFIG_HOME/herdr/config.toml`을 쓰고, `XDG_CONFIG_HOME`도 없으면 `$HOME/.config/herdr/config.toml`을 쓴다. 상대 경로는 `unavailable`로 처리한다.
- 읽는 파일은 현재 사용자 소유의 일반 파일이며 256 KiB 이하의 UTF-8이어야 한다. 읽을 수 없거나, TOML이 틀렸거나, 접두 키가 하나로 정해지지 않으면 추측하지 않고 `unavailable`을 반환한다. 경로, 설정 전문, 사용자 지정 명령(`[[keys.command]]`)의 내용은 응답에 포함하지 않는다.
- 이 값은 게이트웨이가 실행 중인 호스트의 설정이다. `ssh:<profile-id>`처럼 원격에서 설정을 읽을 수 없는 호스트는 추측하지 않고 `unavailable`을 반환한다. 명령 API는 원격 호스트에서도 정상적으로 동작한다. 알 수 없는 호스트는 404 `unknown_host`다. 설정이 바뀐 뒤에는 클라이언트가 다시 요청해야 반영된다. 게이트웨이는 응답을 캐시하지 않는다.

#### 호환성

- `herdr-commands`가 없으면 명령 API를 호출하지 않고 탭·분할 메뉴를 숨긴다. `herdr-keys`가 없으면 키 설정을 조회하지 않고 물리 키 입력을 터미널에 그대로 보낸다. `herdr-commands`만 지원하거나 키 설정을 읽지 못해도 터치 명령은 사용할 수 있다.
- 새 게이트웨이에 이전 클라이언트가 연결해도 기존 API는 바뀌지 않는다. 앱 서명 프로필에서 `/api/close` 등은 그대로이며 새 경로 두 개만 추가됐다.
- 게이트웨이를 이전 버전으로 되돌린 뒤 클라이언트가 종전의 `capabilities`를 보고 요청하면 웹의 `GET /api/herdr/keys`에는 404, `POST /api/herdr/command`에는 405가 돌아온다. 앱에서는 서명 프로필에 없는 두 경로에 400 `invalid_app_request`가 돌아온다. 클라이언트는 `/api/session`을 다시 읽어 더 이상 지원하지 않는 기능을 끈다. 웹은 명령 요청에 404가 돌아와도 세션을 확인한다. 대상이 사라진 경우에도 404가 올 수 있으므로 응답 코드만으로 기능을 끄지 않는다. 명령은 자동으로 다시 보내지 않는다.

### 승인 동작

에이전트(pi)가 도구 실행 전에 묻는 승인 요청을 앱 알림에서 처리하는 경로다. 요청이 아직 유효한지는 요청을 만든 pi 확장만 판단한다. 게이트웨이는 화면 내용, 차단 상태, 키 입력으로 승인 여부를 추정하지 않는다. 통합 방법과 설치 절차는 [승인 동작 연동](approval.ko.md)을 참고한다.

`POST /api/approval/preview`와 `POST /api/approval`은 `Content-Type: application/json`, 본문 최대 4 KiB다. 인증과 Origin 규칙은 `POST /api/close`와 같고, 앱은 `beardr-app-http-v1` 프로필로 경로와 JSON 본문을 서명한다(쿼리 없음). 서명은 경로마다 따로이므로 한 경로의 서명을 다른 경로에 쓸 수 없다. 알 수 없는 필드는 거부한다. 응답은 `Cache-Control: no-store`이고, 게이트웨이는 내용과 토큰을 기록하지 않는다.

먼저 `preview`로 내용을 읽는다.

```json
{"hostId":"local","paneId":"w1:p1","requestId":"<소문자 16진수 32자>"}
```

성공하면 200과 함께 아래를 돌려준다. `truncated` 같은 필드는 없다. `detail`은 bash면 실행할 명령, 다른 도구면 도구 입력의 JSON 전체이며 자르거나 고치지 않는다. `reviewToken`은 소문자 16진수 32자다.

```json
{"requestId":"…","tool":"bash","detail":"…","expiresAtMs":1800000000000,"reviewToken":"<소문자 16진수 32자>"}
```

내용이 확장의 소켓 응답 한도(줄바꿈 포함 4,096바이트)를 넘거나 문자열이 바뀌지 않고는 전달할 수 없으면 토큰 없이 409 `approval_unreviewable`이다. 이때는 승인도 거부도 보내지 않고 터미널에서 처리한다.

그다음 `decision`을 보낸다. 본문에 `preview`가 준 `reviewToken`이 필수이며, 없거나 형식이 틀리면 400 `invalid_approval`이고 확장에는 아무것도 보내지 않는다.

```json
{"hostId":"local","paneId":"w1:p1","requestId":"<소문자 16진수 32자>","reviewToken":"<소문자 16진수 32자>","decision":"approve"}
```

`decision`은 `approve` 또는 `deny`다. `hostId`는 게이트웨이가 실행되는 머신(`local`)만 받는다. 저장 머신(`ssh:…`)은 409 `approval_host_unsupported`이고, 모르는 호스트는 기존 머신 오류(404 `unknown_host` 등)를 따른다. 두 경로의 오류 코드는 아래 표를 함께 쓴다. 토큰이 맞지 않으면 확장이 결정을 적용하지 않고 요청을 계속 대기시키며, 게이트웨이는 409 `approval_unavailable`로 답한다.

| 상태 | `error.code` | 의미 |
| --- | --- | --- |
| 200 | 없음 | `preview`: 내용과 토큰을 돌려준다. `approval`: 확장이 그 요청을 아직 대기 중인 요청으로 확인하고 결정을 적용했다. `{"decision":"approve"}`처럼 보낸 결정을 반환한다. |
| 400 | `invalid_approval` | 형식이 맞지 않거나 알 수 없는 필드가 있다. 확장에는 아무것도 보내지 않는다. |
| 404 | `approval_pane_not_found` | herdr 목록에 pane이 없다. |
| 409 | `approval_stale` | 요청이 이미 끝났거나(로컬 답변·취소·만료·재사용) 다른 요청으로 바뀌었다. 아무것도 적용하지 않았다. |
| 409 | `approval_input_held` | 다른 주체가 입력권을 갖고 있거나 누가 갖고 있는지 알 수 없다. 아무것도 보내지 않았다. |
| 409 | `approval_unreviewable` | `preview` 전용. 요청은 대기 중이지만 전체 내용을 자르거나 바꾸지 않고는 담을 수 없어 검토 토큰이 없다. 결정할 수 없다. |
| 409 | `approval_unavailable` | 확장이 없거나 응답하지 않거나, 응답이 규약에 맞지 않거나 한도를 넘는다. 검토 토큰이 맞지 않는 경우도 같다. 아무것도 적용하지 않았다. |
| 409 | `approval_host_unsupported` | 로컬이 아닌 머신이다. |
| 502 | `approval_pane_unreadable` | herdr pane 목록을 읽지 못했다. 아무것도 보내지 않았다. |
| 503 | `approval_unavailable` | 게이트웨이가 종료 중이다. |

- 이 경로는 입력권을 얻지 않고 터미널에 키나 텍스트를 보내지 않는다. 입력권은 기존 규칙대로 유지한다. 같은 주체가 입력권을 갖고 있거나 아무도 갖고 있지 않을 때만 결정을 전달한다. 다른 기기가 입력권을 가졌으면 관찰자와 마찬가지로 거부한다.
- 한 요청에는 한 번만 결정할 수 있다. 응답을 받지 못한 채 다시 보내면 `approval_stale`이 돌아올 수 있다. 앱은 자동으로 다시 보내지 않는다.
- 확장과의 통신은 게이트웨이 계정 소유 `0700` 디렉터리 안의 `0600` Unix 소켓(pane마다 하나)으로 한다. 소유자나 권한이 맞지 않는 소켓과 디렉터리는 사용하지 않는다.
- `/api/herdr/command`에는 키 입력 기능을 추가하지 않았다.

푸시에서는 로컬 머신의 `blocked` 알림 한 건이 나갈 때만, 그 순간 확장에게 대기 중인 요청을 물어 있으면 암호화된 평문에 `"approval":{"v":2,"request_id":"…","expires_at_ms":1800000000000}`을 넣는다. 요청 내용(명령, 도구 입력)과 검토 토큰은 포함하지 않는다. 여러 pane을 묶은 요약, 완료 알림, 다른 머신의 알림에는 넣지 않는다. 앱은 `v`가 2인 세 필드가 올바를 때만 알림에 `내용 확인` 동작을 붙이고, 앱에서 `preview`로 내용을 읽은 뒤에만 승인·거부를 보낸다.

### 이미지·영상 첨부

- 주인 또는 페어링된 기기가 같은 `Origin`에서 요청해야 한다. 토큰은 발급한 터미널 연결의 입력권과 인증 주체에 묶인다. SSH가 다시 연결되어도 이전 토큰은 쓸 수 없다. 연결이 입력권을 잃으면 토큰이 무효가 되고 읽는 중인 본문도 취소한다. 게이트웨이는 브라우저가 보낸 경로나 파일 이름을 받지 않는다. `pane.list`와 `pane.get`으로 연결한 터미널을 확인해 herdr의 `foreground_cwd`를 읽는다. 이 값은 전경 프로세스 그룹의 작업 폴더이며, 터미널의 OSC 7 출력으로 덮어쓸 수 있는 `cwd`는 사용하지 않는다.
- 이미지는 PNG·JPEG·GIF·WebP 매직 바이트를 확인하고, 32 MiB 상한을 적용한다. 영상은 파일 앞부분의 `ftyp` 박스나 EBML 헤더의 DocType `webm`을 확인해 MP4·MOV·WebM만 받고, 200 MiB 상한을 적용한다. 결과에 따라 `.mp4`, `.mov`, `.webm` 확장자를 붙인다. 디코딩하거나 변환하지 않는다. `Content-Type`이나 매직 바이트가 요청한 종류와 맞지 않으면 415 `invalid_image_format` 또는 `invalid_video_format`, 크기 상한을 넘으면 413 `image_too_large` 또는 `video_too_large`를 반환한다. Android 앱은 `video-attach`가 없으면 영상 선택을 허용하지 않고 「이 PC의 beardr를 업데이트하면 영상을 첨부할 수 있습니다」라고 안내한다. Android 앱 서명은 영상의 `kind`를 기존 `@query` 항목에 포함하며, `Content-Digest`는 이미지와 마찬가지로 원본 전체를 해시한다.
- 주인 또는 페어링된 기기마다 한 건, 게이트웨이 전체에서 세 건을 동시에 처리한다. 본문 읽기는 이미지의 경우 90초 안에, 영상의 경우 900초 안에 끝나야 한다. 영상은 본문 전송이 30초 동안 멈추거나, 처음 30초의 여유를 제외한 평균 수신 속도가 32 KiB/s를 밑돌면 중단한다. 동시 처리 한도를 넘으면 429 `image_upload_busy`, 본문 읽기 제한을 넘으면 408 `image_upload_timeout`을 반환한다. 수신 속도 하한에 걸렸을 때만 `error.reason`에 `low_upload_rate`를 추가한다. 이 필드를 모르는 클라이언트는 기존 시간 초과 안내를 표시할 수 있다.
- 게이트웨이 상태 폴더에 본문을 받은 뒤, 형식과 필요한 서명을 검증하고 나서 로컬 저장 경로를 공개한다. 수신 파일과 대상 `.beardr/`가 같은 파일시스템에 있으면 하드 링크를 만들고, 대체 저장 위치에도 이 방식을 쓴다. `linkat`이 `EXDEV`를 반환할 때만 대상 폴더에 임시 사본을 만든다. 200 MiB 영상 한 건의 파일 데이터는 같은 파일시스템에서 최대 200 MiB를, 서로 다른 파일시스템에서는 합계 최대 400 MiB를 차지한다. Linux에서는 지원하는 경우 이름 없는 수신 파일을 쓴다. macOS 등에서는 `0700` 상태 폴더 안에 `0600` 수신 파일을 만들고 업로드가 끝나거나 취소되면 지운다. 프로세스가 강제 종료되면 이름이 있는 `.receive-*`나 `.upload-*` 임시 파일이 남을 수 있다. 다음 시작 때 상태 폴더와 그 안의 대체 저장 폴더를 검사해, 생성 시각(확인할 수 있는 경우)과 마지막 수정 시각이 모두 1시간보다 오래된 임시 파일만 지운다. 1시간은 영상 본문 수신 900초와 SSH 전송·저장 900초를 합한 30분의 두 배다. 실행 계정이 소유한 일반 파일만 지우며, 심볼릭 링크는 따라가지 않고 지운 개수만 로그에 남긴다.
- 작업 폴더의 `.beardr/`에 UTC 시각과 12자리 16진수 난수로 이름을 생성한다. 로컬에서는 작업 폴더를 알 수 없거나 안전하지 않거나 쓰지 못하면 게이트웨이 상태 디렉터리의 `.beardr/`에 저장하고 `usedFallback: true`를 반환한다. 게이트웨이는 절대 경로에서 유니코드 문자와 숫자, ASCII 공백, `/._-`만 허용한다. 이 제한은 대체 위치에도 적용한다. 심볼릭 링크와 신뢰할 수 없는 상위 디렉터리를 거부한다. 개인 그룹도 그룹 쓰기 예외로 간주하지 않는다. `.beardr/`는 실행 계정 소유의 `0700`이어야 하고, 이미지와 새 `.gitignore`(`*`)는 기존 파일을 덮어쓰지 않고 `0600`으로 만든다. 저장소의 `.gitignore`는 수정하지 않으며 이미지 내용이나 경로를 게이트웨이 로그에 남기지 않는다. 게이트웨이는 관리자(root) 권한으로 실행하지 않는다.
- 원격에서는 기존 SSH 연결의 PTY 없는 실행 채널로 원본 바이트를 보낸다. `/bin/sh`가 실행한 `python3`가 디렉터리 파일 디스크립터를 사용해 안전성을 검사하고, 바이트를 모두 받은 뒤에만 최종 이름을 공개한다. 원격 전송과 저장에도 이미지의 경우 90초, 영상의 경우 900초 제한을 따로 적용한다. 영상 전송이 30초 동안 멈추면 중단한다. 전송 뒤에는 원격 디스크가 쓰기와 동기화를 마치도록 30초에 2 MiB당 1초를 더해 기다리되, 전송과 저장을 합쳐 900초를 넘기지 않는다. 원격 작업 폴더에 저장할 수 없으면 502 `remote_image_storage_failed`를, `python3`를 실행할 수 없으면 502 `remote_image_python_missing`을 반환하며 대체 위치에 저장하거나 경로를 입력하지 않는다. 허용 목록에서 빠졌거나 연결이 끊기면 기존 머신 오류를 쓴다(`unknown_host`, `machine_unavailable` 등).
- 저장한 뒤 기존 입력과 같은 직렬화 구간에서 `pane.send_text`로 `@<절대 경로> `를 보낸다. 경로에 공백이 있으면 pi 자동 완성과 같은 `@"<절대 경로>" `를 보낸다. Enter는 보내지 않는다. attach의 Ctrl+B 접두키가 대기 중이면 저장하기 전에 409 `image_prefix_pending`으로 거부한다. 그 밖에 409 `input_not_ready`, 404 `image_pane_not_found`, 500 `image_storage_failed`, 502 `image_input_failed`가 발생할 수 있다. 성공은 herdr 입력 큐에 경로가 들어갔다는 뜻이며 에이전트가 읽었다는 뜻은 아니다.
- 성공한 업로드와 저장 후 입력에 실패한 파일은 자동으로 삭제하지 않는다. 별도의 저장 용량 할당량은 없다. `.gitignore`는 Git에만 적용되므로 Docker 빌드 컨텍스트, 동기화, 백업, 압축에 `.beardr/`가 포함되지 않도록 별도로 제외하고, 필요 없는 파일은 직접 지운다.

## WebSocket

`/api/ws`의 메시지는 JSON 텍스트다. 다만 아래 「바이너리 출력」을 협상한 연결에서는 터미널 출력(`snapshot`, `pty-data`)만 바이너리 메시지로 온다. `hostId`는 로컬 `local` 또는 허용된 `ssh:<profile-id>`다. attach와 입력권은 `(hostId, terminalId)`와 현재 SSH 연결 세대에 묶인다. 세대가 바뀌면 새로 attach해야 하며 입력권·미전송 입력·출력 재생 버퍼를 넘기지 않는다. 협상하지 않은 연결의 터미널 출력은 임의의 바이트를 전달할 수 있도록 표준 Base64를 사용한다. `cols`는 1–500, `rows`는 1–300이어야 한다. 연결 직후 5초 안에 다음 둘 중 하나를 보낸다.

| 방향 | 메시지 예시 | 설명 |
| --- | --- | --- |
| 브라우저 → 게이트웨이 | `{"type":"attach","hostId":"local","terminalId":"term-1","cols":80,"rows":24}` | attach를 열거나 공유한다. 처음 들어온 브라우저가 입력권을 얻는다. 다른 브라우저는 관찰자다. |
| 브라우저 → 게이트웨이 | `{"type":"take-over","hostId":"local","terminalId":"term-1","cols":80,"rows":24}` | 첫 메시지로만 보낸다. 게이트웨이 내부의 입력 연결을 바꾸거나, 다른 herdr 클라이언트가 독점 중이면 `terminal attach --takeover`로 가져온다. |
| 게이트웨이 → 브라우저 | `{"type":"snapshot","role":"writer","offset":4,"data":"dGVzdA=="}` | 이전 출력의 마지막 최대 128 KiB와 접속 시 역할(`writer` 또는 `observer`)을 한 번 보낸다. 이전 출력이 없으면 `offset:0`, `data:""`다(바이너리 출력에서는 본문이 없는 9바이트 메시지). `writer`도 `input-ready` 전에는 입력할 수 없다. |
| 게이트웨이 → 브라우저 | `{"type":"pty-data","offset":6,"data":"DQo="}` | 새 출력. `offset`은 이 연결의 재전송분을 포함한 누적 원본 바이트 수다. |
| 브라우저 → 게이트웨이 | `{"type":"pty-ack","offset":6}` | 렌더러가 처리한 마지막 누적 오프셋. 이전/중복 ACK는 무시하고, 미래 오프셋은 오류로 처리한다. |
| 게이트웨이 → 브라우저 | `{"type":"input-ready"}` | attach의 첫 화면을 확인하고 입력권을 얻으면 보낸다. 이미지 업로드에 쓰는 `imageToken` 필드(32자리 소문자 16진수)를 추가한다. 입력권을 가진 브라우저가 닫히면 가장 먼저 접속한 관찰자가 입력권을 얻는다. |
| 브라우저 → 게이트웨이 | `{"type":"input","id":1,"data":"한글"}` | UTF-8 원시 입력은 herdr `pane.send_text`, 붙여넣기는 `pane.send_input`으로 보낸다. attach에서 해석해야 하는 입력만 PTY에 쓴다. `data`는 Base64가 아니다. |
| 브라우저 → 게이트웨이 | `{"type":"send-keys","id":2,"keys":["shift+enter"]}` | pane ID로 herdr의 `pane.send_keys`를 호출한다. |
| 브라우저 → 게이트웨이 | `{"type":"scroll","id":3,"scroll":{"action":"wheel","steps":2,"column":10,"row":5,"modifiers":0}}` | 양수는 과거 출력 쪽, 음수는 최신 출력 쪽 휠 입력을 보낸다. `steps`는 ±1–32이며, 좌표는 0부터 시작하는 셀 번호다. `modifiers`의 Shift·Alt·Ctrl 비트는 각각 4·8·16이다. |
| 브라우저 → 게이트웨이 | `{"type":"scroll","id":4,"scroll":{"action":"bottom"}}` 또는 `{"type":"scroll","id":4,"scroll":{"action":"position"}}` | `bottom`은 `pane.scroll`로 맨 아래로 이동하고, `position`은 `pane.get`으로 위치를 읽는다. 두 응답에는 `offsetFromBottom`(하단 기준 줄 수)이 포함된다. |
| 브라우저 → 게이트웨이 | `{"type":"scroll","id":5,"scroll":{"action":"to","offsetFromBottom":120}}` | 출력 검색 결과로 이동한다. `pane.get`으로 현재 위치를 읽고 목표와 다를 때만 `pane.scroll`을 호출하며, 응답에는 herdr가 보정한 `offsetFromBottom`이 포함된다. `offsetFromBottom`은 0–10,000,000이고 범위를 벗어난 값은 잘못된 `scroll` 입력으로 보고 `input_not_ready` 오류로 거부한다. 다른 `scroll`과 같이 입력권이 있는 연결만 보낼 수 있다. |
| 브라우저 → 게이트웨이 | `{"type":"scroll","id":5,"scroll":{"action":"pi-reply"}}` | `pi-reply` 기능이 있는 게이트웨이에서 입력권 소유자만 쓴다. pi의 최근 1,000행에서 마지막 답변의 첫 줄을 찾아 공유 화면 맨 위로 옮긴다. 답변이 짧으면 맨 아래까지 이동한다. 성공하면 `offsetFromBottom`을 반환한다. pi 1.10.0의 dark·light 테마처럼 사용자 배경과 편집기 경계가 뚜렷한 출력에서만 판별한다. 구분할 수 없으면 움직이지 않고 `pi_reply_not_found`로 응답한다. |
| 게이트웨이 → 브라우저 | `{"type":"input-accepted","id":2}` | herdr 소켓의 응답을 받았거나, attach 예외에서 PTY 로컬 쓰기가 끝났다. 빈 입력은 아무 작업 없이 성공한다. 어느 경로에서도 pane의 프로그램이 읽거나 처리했음을 보장하지 않는다. |
| 브라우저 → 게이트웨이 | `{"type":"resize","cols":100,"rows":32}` | 입력권이 있는 연결만 크기를 바꾼다. |
| 브라우저 → 게이트웨이 | `{"type":"focus-pane"}` | `attach-focus`를 지원할 때, 이미 연결한 pane을 다시 선택하면 보낸다. 관찰자도 보낼 수 있다. 같은 연결과 입력권을 유지한 채 연결된 pane의 탭에만 포커스를 맞춘다. 별도 응답은 없다. |
| 브라우저 → 게이트웨이 | `{"type":"detach"}` | 이 연결을 끝낸다. herdr의 원래 pane 프로세스는 종료하지 않는다. |
| 게이트웨이 → 브라우저 | `{"type":"pty-exit","reason":"pty-exit","exitCode":0}` | 종료 이유(`normal`, `takeover`, `flow-control`, `pty-exit`). `exitCode`는 확인할 수 있을 때만 보낸다. |
| 게이트웨이 → 브라우저 | `{"type":"error","id":2,"code":"pane_send_failed"}` | herdr가 입력 큐 수락을 거부했다(예: 큐가 가득 찼거나 닫힘). 연결한 pane을 복구하지 못하면 `pane_not_found`를 보낸다. 그 밖의 입력 실패는 `input_failed`다. `id`가 없는 `attach_busy`, `pane_not_found`, `error`는 스트림 종료를 뜻한다. 머신 오류는 `unknown_host`(미허용·비활성·삭제), `machine_unavailable`(연결 불가), `machine_auth_required`(SSH 인증 실패), `machine_host_key_error`(호스트 키 불일치·미등록, 관리자 조치 필요), `machine_ssh_unsupported`(로컬 OpenSSH 8.7 미만), `machine_herdr_missing`(원격에서 herdr 실행 파일을 찾지 못함), `machine_target_changed`(같은 ID의 SSH 대상이 바뀜), `machine_session_refused`(원격 sshd의 세션 수 제한 등으로 새 세션 거부), `machine_incompatible`(지원하지 않는 herdr 버전 또는 설정)으로 알린다. 점검과 변경 API는 [오류 코드](error-codes.md)의 `machine_*` 코드를 `{"error":{"code","help"}}`로 반환한다. |

같은 게이트웨이에 LAN과 Tailscale로 각각 페어링한 Android 앱은 LAN을 먼저 시도한다. 서명으로 인증한 두 경로의 `/api/session` 응답에 `gateway-id` 기능과 동일한 `gatewayId`(상태 디렉터리별 64자리 소문자 16진수)가 있고 `gatewayPath`가 각각 `lan`, `tailscale`일 때만 두 경로를 묶는다. 일반 프록시나 브라우저에는 이 값을 제공하지 않는다. 식별자는 인증 수단이 아니다. 각 경로에 발급된 자격만 쓰며, 인증 실패나 LAN 지문 불일치, 식별자 변경 시 다른 경로로 넘어가지 않는다.

경로를 바꿀 때 Android는 `attach`에 `"observerOnly":true`와 `"focus":false`를 보낸다. 게이트웨이는 입력권을 가진 클라이언트가 없거나 기존 클라이언트가 떠나도 이 연결에는 입력권을 부여하지 않는다. 사용자가 직접 `take-over`를 요청해야 입력할 수 있다. Android는 같은 게이트웨이에 알림을 한 번만 등록하고, 알림을 끄면 두 경로의 등록을 모두 해제한다.

`/api/session`이 `attach-focus`를 알릴 때만 `attach`나 `take-over`에 선택적 불리언 `focus`를 넣거나 `focus-pane`을 보낸다. 이전 게이트웨이는 알 수 없는 필드나 메시지를 거부한다. 새 게이트웨이는 `focus`를 생략하면 `true`로 처리한다. 자동으로 연결을 열거나 복구할 때 보내는 `"focus":false`는 최초 attach뿐 아니라 이후 관찰자 자동 승격 때도 탭 전환을 생략한다. 사용자가 입력권을 직접 가져올 때는 `focus`를 생략한다. Android 렌더러가 기존 인수 연결을 자동으로 복구하는 경우에는 연결 방식을 유지하고 `"focus":false`를 보낸다. 웹은 연결 오류 뒤 재연결 전에 이미 읽는 `/api/session` 응답으로 지원 여부를 갱신한다. Android는 같은 pane 연결을 다시 열기 전에 `/api/session`을 한 번 확인한다. 응답에서 `attach-focus`가 사라졌다면 이후 연결에서는 새 필드와 메시지를 보내지 않는다.

클라이언트는 `input`, `send-keys`, `scroll`, 이미지 첨부를 같은 FIFO에 넣는다. 기본 모드는 WebSocket 입력마다 해당 `id`의 `input-accepted` 또는 `error`를 기다린다. 일반 입력 오류는 해당 요청만 거부한다. `pane_not_found`는 스트림도 종료한다. 두 모드 모두 이미지 첨부 전에는 모든 앞선 입력 응답을 기다리고, 첨부 HTTP 요청이 끝날 때까지 뒤의 입력을 보내지 않는다.

`/api/session`이 `input-pipeline` 기능을 알렸을 때만 클라이언트가 `attach` 또는 `take-over`에 `"inputPipeline":true`를 붙일 수 있다. 게이트웨이는 이 연결의 `input-ready`에 `"inputWindow":8`을 넣는다. 각 입력의 `id`는 연결마다 1부터 시작해 32비트 부호 없는 정수 범위에서 순환한다. 입력 응답을 받지 않은 건수는 `inputWindow`를 넘지 않아야 한다. 게이트웨이는 입력을 순서대로 받고, 한 건씩 기존 herdr 경로로 전달한 뒤 `id`별로 응답한다. 앞선 입력의 처리 결과를 기다리는 동안에도 뒤의 입력을 수신할 수 있다. Android와 웹 클라이언트는 attach PTY로 갈 수 있는 입력의 앞뒤에서 응답을 기다린다. 여기에는 휠과 이스케이프 입력(마우스·PgUp·PgDn 등), Ctrl+B, 접두키를 소비할 수 있는 입력이 포함된다. 이 대기는 기존 모드와 같은 전송 타이밍을 유지하지만, PTY 쓰기 완료가 attach의 읽기 완료를 뜻하지 않으므로 pane에서 관찰되는 처리 순서까지 보장하지는 않는다.

#### 바이너리 출력(`pty-binary`)

`/api/session`의 `capabilities`에 `pty-binary`가 있을 때만 클라이언트가 `attach` 또는 `take-over`에 `"binaryOutput":true`를 붙일 수 있다. 협상 결과는 그 연결에만 적용되며 `inputPipeline`·`focus` 협상과 독립이다. 같은 터미널에 붙은 다른 연결, 입력권을 넘겨받는 새 연결, 재연결한 연결은 각자 협상한다.

- 필드가 없으면 게이트웨이는 위 표와 바이트 단위로 같은 JSON·Base64 메시지를 보낸다.
- 필드가 있으면 `snapshot`과 `pty-data`만 바이너리 메시지로 보낸다. 형식은 `[u8 종류][u64 리틀 엔디언 offset][원시 바이트]`이며 헤더는 9바이트다. 종류 1은 `writer` snapshot, 2는 `observer` snapshot, 3은 `pty-data`다. 이전 출력이 없는 snapshot은 본문 없이 헤더만 보낸다. 입력권 승격은 기존과 같이 JSON `input-ready`로 알린다.
- `offset`의 뜻은 JSON과 같다. 이 연결이 지금까지 받은 청크의 끝까지의 누적 원본 바이트 수이며, snapshot 청크의 `offset`은 그 snapshot의 길이다. 다른 연결의 `offset`과 비교하지 않는다. `pty-ack`는 같은 값을 JSON 텍스트로 보낸다. 흐름 제어(4008)와 ACK 뒤 재개는 모드와 관계없이 같다.
- 그 밖의 모든 메시지(`input-ready`, `input-accepted`, `error`, `pty-exit`, 입력, `pty-ack`, `resize`, `detach`)는 JSON 텍스트 그대로다. 입력 순번, `inputWindow`, `discardAfter`, 실패한 입력을 다시 보내지 않는 규칙은 바뀌지 않는다. 클라이언트가 보내는 바이너리 메시지는 모든 연결에서 오류다.
- 한도: snapshot은 최대 128 KiB, 청크는 최대 8 KiB이므로 헤더를 더해도 메시지 한도(256 KiB)를 넘지 않는다. 본문은 Base64가 없어 JSON보다 약 4/3배 작다. 지연이나 CPU 개선은 측정하지 않았다.
- 클라이언트는 다음을 프로토콜 오류로 보고 연결을 닫는다. 협상하지 않은 연결의 바이너리 메시지, 협상한 연결의 텍스트 `snapshot`·`pty-data`, 9바이트보다 짧은 메시지, 종류 1~3 밖의 값, snapshot 앞의 `pty-data`나 둘째 snapshot, 연속하지 않는 `offset`, 64비트 부호 있는 정수 범위(웹은 안전 정수 범위)를 넘는 `offset`.
- 호환성: 구 클라이언트는 필드를 보내지 않으므로 새 게이트웨이와 JSON으로 동작한다. 새 클라이언트가 구 게이트웨이에 붙으면 `capabilities`에 `pty-binary`가 없어 필드를 보내지 않는다. 게이트웨이를 롤백한 직후 클라이언트의 `capabilities` 사본이 낡았다면 `deny_unknown_fields`를 쓰는 구 게이트웨이가 `binaryOutput`을 거부해 연결이 끊긴다. 웹은 연결 오류 뒤 재연결 전에, Android는 같은 pane 연결을 다시 열기 전에 `/api/session`을 다시 읽어 필드를 뺀다(`inputPipeline`과 같은 경로).

파이프라인에서 일반 입력을 처리하지 못하면 해당 `id`의 `error`만 보낸다. 빈 키 목록이나 허용 범위를 벗어난 휠 값은 `input_not_ready`, herdr가 큐 수락을 거부하면 `pane_send_failed`, 붙여넣기 크기 초과나 처리 시간 초과는 `input_failed`로 응답한다. 게이트웨이는 연결을 유지하고 뒤의 입력을 순서대로 계속 처리한다. 실패하거나 시간이 초과된 입력은 일부 실행되었을 수 있으므로 다시 보내지 않는다. attach PTY로 갈 수 있던 입력이 실패하면 접두키가 남아 있을 수 있으므로 클라이언트는 다음 원시 입력의 앞뒤에서도 응답을 기다린다.

`pane_not_found`, 원격 머신 오류, 인증 종료, `detach`, 입력권 인수는 기존과 같이 연결을 닫는다. 순번이 맞지 않거나 전송 한도를 넘겼다면 위반한 `id`에 `input_sequence` 또는 `input_window_full`을 보내고 `"discardAfter":false`로 닫는다. 이 경우 실행 중이던 입력의 결과는 알 수 없고 대기하던 입력은 실행하지 않는다. 머신 오류나 `pane_not_found`처럼 순번이 붙은 스트림 종료 오류에는 `"discardAfter":true`를 붙인다. 클라이언트는 이전 게이트웨이가 일반 입력 오류에 이 필드를 붙이는 경우에도 연결을 닫고 뒤 입력을 폐기한다. 어떤 종료 상황에서도 다른 연결로 입력을 재전송하지 않는다.

게이트웨이는 입력권과 준비 상태를 확인한 뒤 입력을 한 번에 하나씩 처리한다. herdr 0.9.5에서 `pane.send_text`, `pane.send_input`, `pane.send_keys`는 같은 pane 입력 큐에 기록하므로, 성공한 소켓 입력끼리는 큐 순서가 보장된다. 로컬의 일반 원시 입력, 붙여넣기, 논리 키는 전송 직전 `pane.get`으로 하단 기준 스크롤 위치를 읽고, 0이 아닐 때만 `pane.scroll(0)`을 호출한다. herdr 0.9.5의 `pane.scroll_changed` 구독도 100ms 주기로 내부에서 `pane.get`을 호출한다. 입력마다 소켓 왕복이 하나 더 들지만, 구독 알림이 늦거나 pane이 이동해 이전 ID로 구독이 남는 문제를 피한다. 조회·스크롤·입력이 하나의 원자적 연산은 아니므로, 조회 직후 다른 클라이언트가 스크롤하면 그 변화까지 반영하지는 못한다.

원격은 `pane.get`으로 터미널 ID와 하단 스크롤을 확인한 시각을 최대 1초 동안 재사용한다. 같은 입력권으로 연속 타이핑할 때는 입력 RPC만 보내므로 왕복이 한 번이다. 권한 변경, attach 전용 입력, 오류나 pane 재탐색이 있으면 캐시를 초기화한다. 외부 클라이언트가 그 사이 스크롤을 변경하면 다음 확인 전까지는 화면을 하단으로 되돌리지 않을 수 있다. 머신이 하나라도 있을 때만 브라우저가 5초마다 목록을 갱신하며, 게이트웨이는 머신 목록을 5초마다 `session.snapshot`으로 갱신하고 브라우저에는 목록 필드만 보낸다. 머신별 재연결 대기는 약 2초에서 시작해 최대 약 60초까지 증가한다. 느린 머신을 기다리느라 HTTP 목록 응답을 멈추지 않는다.

pane이 다른 workspace로 옮겨져 herdr가 `pane_not_found`로 요청을 거부하거나, `pane.get`의 `terminal_id`가 연결한 터미널과 다르면 `pane.list`에서 원래 `terminal_id`를 찾는다. 찾으면 새 pane ID로 한 번 더 시도한다. 다시 유효한 pane을 확인하지 못하면 입력과 스트림에 `pane_not_found`를 보내고 attach를 닫는다. 타임아웃이나 소켓 단절은 이미 입력을 받았는지 알 수 없으므로 재시도하지 않는다. 각 입력에 적용하는 3초 한도에는 조회, 조건부 스크롤, 입력 RPC와 pane 복구 시도가 모두 포함된다.

로컬·저장 머신의 휠 요청은 attach PTY에 보낸다. 브라우저에 보이는 마우스 모드는 attach의 캡처 설정이므로 pane 앱의 모드를 알 수 없다. herdr는 실행 중인 앱의 모드를 보고, 마우스 보고가 켜져 있으면 앱에 휠 이벤트를 보내고 대체 화면과 대체 스크롤 모드가 함께 켜져 있으면 앱에 방향키를 보낸다. 그 외에는 pane의 스크롤백을 움직인다. 스크롤 위치는 pane의 공유 상태이므로 같은 화면을 보는 다른 기기에도 변화가 보인다. 관찰자는 입력권을 얻기 전에는 스크롤할 수 없다.

기존처럼 attach는 출력과 크기 변경을 맡는다. 수식키 없는 PgUp·PgDn(Kitty 형식 포함), 마우스 보고, 포커스 이벤트(`CSI I`/`CSI O`), 원시 Ctrl+B attach 접두키와 이어지는 원시 입력도 attach가 해석한다. 포커스 이벤트를 소켓으로 우회하지 않고 attach에 넘겨 herdr가 해석하도록 한다. herdr 0.9.5의 일반 클라이언트는 포커스를 얻을 때 설정에 따라 재그리기와 색상 모드 질의를 하지만, 같은 버전의 직접 `terminal attach` 경로에서는 이 동작을 호출하지 않는다. 접두키 판정은 Kitty·modifyOtherKeys 키 코드와 수식키를 해석하며 Caps Lock·Num Lock 비트는 무시한다. **PTY 로컬 쓰기는 pane 큐 수락 응답이 아니므로 이 예외와 소켓 입력 사이에는 pane 순서를 보장하지 않는다.**

브라우저는 직렬화한 입력 메시지가 256 KiB를 넘으면 전송하지 않고 더 작은 단위로 나누라고 알린다. 붙여넣기는 브라우저에서 화면의 bracketed paste 모드와 관계없이 `ESC[200~`와 `ESC[201~` 사이에 넣어 단일 `input`으로 전송한다. 브라우저와 게이트웨이는 본문에서 줄바꿈·탭을 제외한 제어 문자를 제거하고, 정리한 UTF-8 본문이 32 KiB를 넘으면 전체를 거부한다. 브라우저가 bracketed paste 꺼짐을 보고 있으면 줄바꿈이 든 텍스트는 확인을 받은 뒤에만 전송한다. 이때 LF·CRLF는 CR로, 탭은 공백으로 바꾼다. 게이트웨이는 전송용 wrapper를 제거해 `pane.send_input`을 호출한다. 실제 pane에 붙이는 wrapper는 herdr가 pane 모드를 기준으로 결정한다. attach 접두키가 대기 중인 예외에서는 wrapper를 유지해 attach에서 이어서 처리한다. macOS의 herdr 0.9.5는 `pane.send_input`을 큐에 넣기 전에 PTY가 canonical 모드인지 확인한다. 이 모드에서 인코딩한 입력에 `_PC_MAX_CANON`보다 긴 줄이 있으면 `pane_send_failed`로 요청 전체를 거부한다. 이 검사는 이전 입력에서 끝나지 않은 줄까지 합산하지 않으며, raw 모드와 `pane.send_text`에는 같은 검사를 적용하지 않는다. 따라서 게이트웨이의 32 KiB 제한을 넘지 않는 붙여넣기도 macOS에서 거부될 수 있다.

### 인라인 이미지 WebSocket

`GET /api/graphics`는 인라인 이미지 실험 기능의 WebSocket이다. 저장된 설정이 없으면 브라우저는 로컬 또는 허용된 원격 pane에 처음 연결할 때부터 이 소켓을 연다. 설정에서 부작용 경고를 확인하고 기능을 끌 수 있으며, `localStorage`에 저장된 끄기 설정은 새로고침한 뒤에도 적용된다. 저장소에 접근할 수 없으면 기본으로 켜고 현재 페이지에서 끌 수 있다. 인증, `Origin` 확인, 기기 해지, 게이트웨이 종료는 `/api/ws`와 같은 정책을 따른다. 그래픽 소켓을 열지 못하거나 그래픽 채널만 종료되어도 글자와 입력은 기존 `/api/ws` 연결에서 계속 처리한다.

- 웹과 Android에서 pane을 직접 선택하거나 다시 시도 버튼으로 열거나 입력권을 직접 가져오면, 게이트웨이는 `/api/ws`에서 연결한 pane이 속한 탭에 포커스를 맞춘다. 이미 연결한 pane을 다시 고르면 연결을 유지한 채 포커스만 맞춘다. 앱 실행이나 수동 새로고침 직후 마지막 pane을 복원하거나 대체 pane을 처음 열 때도 포커스를 맞춘다. 웹에서 소켓 업그레이드가 거절되어 첫 `attach`를 보내지 못했다면 같은 pane에 다시 시도할 때 원래의 포커스 요청을 유지한다. `attach`를 보낸 뒤의 소켓 재연결, 백그라운드 복귀, 렌더러 복구, 원격 머신이 늦게 허용되어 이뤄지는 복원, 웹 자동 새로고침 뒤 복원은 포커스를 생략한다. 포커스가 허용된 연결만 관찰자가 자동 승격될 때도 탭을 바꾼다. 이미 포커스된 탭은 건너뛴다. 이 동작은 이미지 설정과 무관하며, 로컬과 공유가 허용된 원격 머신의 기존 attach 권한을 따른다. 포커스 이동에 실패해도 로그만 남기고 텍스트와 입력은 계속 처리한다.
- 클라이언트는 첫 텍스트 메시지로 `{"type":"graphics-attach","hostId":"local","terminalId":"…","viewerId":"…","geometry":{"cols":80,"rows":24,"cellWidth":10,"cellHeight":17}}`를 보낸다. `hostId`는 `/api/ws`와 같으며, 이전 클라이언트가 생략하면 `local`로 처리한다. 게이트웨이는 해당 호스트의 pane 목록에서 `terminalId`를 확인한다. `geometry`는 브라우저 터미널의 열·행과 셀 크기(CSS 픽셀)다. 값이 바뀌면 `{"type":"graphics-resize","geometry":{…}}`를 보낸다. 게이트웨이는 공유 레이아웃 크기로 시작한다. 대상 pane에 필요한 공간에 맞춰 현재 표면 크기를 조정하며, 처음의 공유 레이아웃보다 작게 줄이지 않는다. `viewerId`는 같은 그래픽 보기의 자동 재접속을 식별하는 선택 항목이다. 호스트, 터미널, pane 및 SSH 연결 세대가 같고 레이아웃이 바뀌지 않았으면 직전 표면 크기를 이어 쓴다. 한도 안에서 충분히 확대하지 못하면 브라우저에 알린다.
- 게이트웨이는 `remote-client-bridge`가 사용하는 클라이언트 소켓(`herdr-client.sock` 등)을 연다. 로컬은 직접 연결하고, 저장 머신은 검증한 named session의 API 소켓과 같은 디렉터리에 있는 클라이언트 소켓을 기존 SSH 마스터로 별도 전달한다. 브라우저는 주소나 소켓 경로를 지정할 수 없다. 머신 공유를 철회하거나 SSH 연결이 끊기면 해당 그래픽 연결도 닫힌다. 그래픽 소켓 자체는 herdr를 시작하거나 탭을 바꾸지 않으며, `direct_graphics`와 셀 패치를 협상하지 않는다. herdr 0.9.5에서는 `/api/ws`가 포커스를 맞추면 이미 열린 그래픽 소켓에서도 대상 pane의 장면을 받으므로 다시 연결할 필요가 없다.
- 그래픽 연결을 열거나 크기를 조절하면 해당 머신의 데스크톱 herdr 레이아웃과 다른 탭의 PTY 크기(행·열과 픽셀)가 바뀔 수 있다. pane 전환이나 재접속 때도 바뀔 수 있으며, SIGWINCH가 발생하거나 활성 탭의 알림이 생략될 수 있다. 기능을 꺼서 공유 레이아웃이 돌아와도 다른 herdr 앱이 크기를 다시 맞출 때까지 바뀐 PTY 크기가 남을 수 있다.
- 바이너리 메시지는 리틀 엔디언 `u32` JSON 바이트 길이, UTF-8 JSON, 이미지 데이터 순이다. `visible`, `cols`, `rows`는 대상 pane의 표시 여부와 영역이다. `assets`에는 이미지(`id`, `width`, `height`, `format`: `0` RGB, `1` RGBA, `2` PNG, `byteLength`)를 적고 같은 순서로 바이트를 보낸다. `placements`는 pane 안쪽을 기준으로 한 전체 배치(`id`, `col`, `row`, `cols`, `rows`, `sourceX`, `sourceY`, `sourceWidth`, `sourceHeight`, `offsetX`, `offsetY`, `z`)다. 오프셋은 해당 장면의 `cellWidth`, `cellHeight` 픽셀을 기준으로 한다. `retained`는 배치 밖에서도 보관할 수 있는 ID이며, `omitted`는 예산으로 보내지 못한 자산이다. `more: true`이면 같은 장면의 자산이 다음 메시지에도 이어진다. 다른 pane과 팝업의 그래픽은 전송하지 않는다.
- `/api/session`의 `capabilities`에 `graphics-zlib`이 있고 클라이언트가 zlib을 해제할 수 있으면, 첫 `graphics-attach`에 선택 필드 `"assetCompression":"zlib"`을 넣을 수 있다. 웹에서는 `DecompressionStream('deflate')`를 사용할 수 있어야 한다. 이 필드가 없으면 게이트웨이는 기존 바이너리 형식과 바이트를 그대로 보낸다. 협상 결과는 그래픽 연결 하나에만 적용된다.
- 동의한 연결에만 게이트웨이가 RGB·RGBA 자산을 각각 zlib 스트림(RFC 1950)으로 압축할 수 있다. 압축된 자산에는 `"encoding":"zlib"`과 원래 픽셀 바이트 길이 `decodedByteLength`를 기록한다. `byteLength`는 항상 전송한 자산 바이트 길이다. 압축 결과가 원본보다 1/8 이상 작지 않거나 형식이 PNG이면 두 필드를 생략하고 원래 바이트를 보낸다. 256 KiB 이상의 자산은 여러 위치의 표본이 거의 줄지 않을 때 전체 압축을 건너뛴다. 압축해도 자산 ID, 픽셀 형식, 장면 분할 기준은 바뀌지 않는다.
- `/api/session`의 `capabilities`에 `graphics-window`가 있으면 클라이언트는 첫 `graphics-attach`에 선택 필드 `"packetWindow":true`를 넣을 수 있다. 이 필드가 없으면 게이트웨이는 아래의 기존 방식대로 한 메시지씩 보낸다. 동의한 연결에서는 `graphics-ack`를 받지 않은 메시지를 최대 4개, 전송 바이트 합계로는 메시지 하나의 최대 크기까지 먼저 보낸다. ACK는 보낸 순서대로 가장 오래된 메시지를 확인하며, 받지 않은 메시지가 없는데 ACK가 오면 연결을 닫는다. 장면을 건너뛰거나 합치지 않는다. 뒤의 장면이 앞에서 보낸 자산을 참조할 수 있기 때문이다. 클라이언트는 적용 중인 메시지를 포함해 같은 한도로 수신 큐를 세고, 받은 순서대로 적용한 뒤에 ACK를 보낸다. 협상 결과는 그래픽 연결 하나에만 적용되며 `assetCompression`과 독립적이다.
- 기존 방식의 게이트웨이는 한 번에 한 메시지만 보내고 `{"type":"graphics-ack"}`를 4초 동안 기다린다. `packetWindow` 연결에서는 확인받지 않은 메시지 가운데 가장 오래된 메시지가 그 자리에 온 때부터 4초를 기다리고, 메시지 전송 자체에도 별도로 4초 한도를 둔다. 10초마다 ping을 보내며 5초 동안 pong이 없으면 연결을 닫는다. 실패 시 `{"type":"graphics-unavailable"}`를 보내고 브라우저는 지수 백오프로 다시 연결한다. 게이트웨이당 활성 그래픽 연결은 하나다. 새 연결이 기존 연결을 대체하면 이전 연결의 종료 코드 `4001`에는 자동 재연결하지 않는다.
- 이미지의 전송 크기 합계와 RGBA 기준 크기 합계(`width × height × 4`)는 메시지마다 각각 30 MiB, 자산은 64개로 제한한다. JSON 메타데이터는 별도로 3 MiB까지 보낸다. 압축 자산은 해제하기 전에 `decodedByteLength`가 30 MiB 이하이고, RGB라면 `width × height × 3`, RGBA라면 `width × height × 4`와 일치하는지 검사한다. 해제 결과가 그 길이와 정확히 일치하지 않거나 zlib 스트림이 잘못됐으면 기존의 잘못된 장면과 마찬가지로 적용·ACK 없이 그래픽 채널을 다시 연결한다. 브라우저는 PNG의 IHDR을 확인하고 캐시를 64 MiB로 제한한다. 먼저 화면 밖의 retained 이미지를 비우고, 버린 이미지가 다시 필요할 때 그래픽 연결을 다시 열어 herdr가 해당 바이트를 다시 보내도록 요청한다.
- 텍스트 attach와 인라인 이미지는 서로 다른 연결로 전송되므로 프레임 동기화는 보장하지 않는다. 브라우저가 자체 스크롤백을 표시할 때는 현재 herdr 화면과 겹치는 행에만 이미지를 그린다. 과거 이미지가 필요하면 herdr 쪽에서 스크롤해야 한다. 토글을 끄거나 pane을 바꾸면 이전 채널과 배치를 버린다.

## 흐름 제어 및 종료

- 브라우저는 고정 버전의 ghostty-web `Terminal.write()`가 WASM에서 바이트를 동기적으로 파싱하고 반환한 뒤 ACK를 보낸다. 탭이 숨겨지면 멈출 수 있는 `requestAnimationFrame` 기반 콜백은 기다리지 않는다. 처리하지 않은 출력의 ACK는 보내지 않는다. 브라우저나 운영체제가 페이지 자체를 멈추면 ACK도 멈출 수 있다.
- 한 구독의 미확인 출력이 256 KiB에 차면 PTY 읽기를 중단한다. 남은 모든 구독의 미확인 출력이 64 KiB 이하가 되면 읽기를 재개한다. 중단 상태에서 64 KiB를 넘은 구독의 ACK가 2초 동안 전진하지 않거나 그 구독이 읽기를 10초 동안 계속 막으면 해당 구독만 4008로 종료한다. ACK가 조금씩 전진해도 10초 한도는 초기화하지 않는다. 출력 중단과 입력 경로는 독립적이다.
- 로컬은 마지막 연결이 떠난 뒤에도 최대 30초 동안 attach를 유지한다. 이 사이 다시 연결하면 마지막 최대 128 KiB를 재전송한다. 원격은 마지막 연결이 떠나면 attach를 바로 닫고 다음 연결에는 이전 재생 버퍼를 보내지 않는다. 바로 다시 연결하면 직전 attach의 종료를 짧게 기다리고, 직전에 게이트웨이가 닫은 경우에 한해 `attach_busy`를 짧게 재시도한다. 프런트엔드는 새 터미널에 재전송분을 적용하고, 연결별 오프셋으로 ACK를 보낸다. 이전 연결의 입력은 다시 보내지 않는다. 유효한 UTF-8 문자 중간에서 재전송을 시작하지 않는다. 끝에 있는 미완성 문자의 바이트는 후속 출력으로 넘긴다. 이 재전송분은 바이트열의 끝부분이지 터미널 상태의 스냅샷은 아니다. 자르기 전에 시작된 OSC·DCS·CSI 시퀀스나 모드를 재현하려면 앞부분부터 파싱한 상태가 필요하므로 ANSI 경계나 화면 전체의 복원은 보장하지 않는다.
- 전송 버퍼까지 막힌 경우에는 종료 프레임이 전달되지 않을 수 있다. 브라우저는 일시적으로 끊기면 최대 15초의 지수 백오프와 무작위 지연을 두고 계속 재연결한다. 숨긴 탭에서는 시도하지 않고, 다시 보이거나 온라인으로 돌아오면 대기 시간을 건너뛴다. 자동 재연결은 다른 작성자의 입력권을 가져오지 않는다.

| Close 코드 | 이유 | 브라우저 동작 |
|---|---|---|
| `1000` | `normal`, `pty-exit` | 자동으로 다시 연결하지 않는다. |
| `1001` | `gateway-stopping`: 플러그인 또는 CLI의 `stop`, 종료 신호 등으로 게이트웨이가 내려간다. | 자동으로 다시 연결한다. `1012`(Service Restart)를 받아도 같은 방식으로 처리한다. |
| `1008` | `unauthenticated`: 페어링이 만료됐거나 기기를 해지했다. | 자동 연결을 중단하고 페어링 화면으로 돌아간다. |
| `4008` | `flow-control` | 자동으로 다시 연결한다. |
| `4009` | `takeover` | 다른 클라이언트가 가져갔음을 표시한다. 자동으로 다시 붙지 않는다. |
| `1011` | `error`, `attach_busy`, `pane_not_found` 또는 앞의 머신 오류 | 일반 오류만 자동으로 다시 연결한다. `attach_busy`일 때는 사용자가 직접 `take-over`할 수 있다. |
- `terminal attach`의 입력 준비 판정(첫 동기화 렌더링 프레임)과 외부 클라이언트의 busy/takeover 진단은 herdr 0.9.x 출력에 의존한다. 격리한 0.9.5에서 시험한다. herdr 버전을 바꾸면 이 계약을 다시 확인해야 한다.

| Transport 항목 | 대응 |
| --- | --- |
| `listPanes()` / `listHosts()` | `GET /api/panes` / `GET /api/hosts`. `pane-catalog`가 있으면 `GET /api/catalog` 한 번으로 둘을 함께 읽을 수 있다. |
| `readKeybindings()` | `GET /api/keybindings`; `text`의 값 또는 요청 오류 |
| `attach()` / `Stream.output` | WebSocket의 첫 `attach` 또는 `take-over`; `snapshot` 뒤 `pty-data`; 데이터는 Base64(또는 `pty-binary` 협상 시 바이너리 프레임 본문)에서 `Uint8Array`로 변환 |
| `Stream.inputReady` | `input-ready`에서 `true`, 그 전에 스트림이 끝나면 `false` |
| `Stream.write` / `Stream.sendKeys` | `input` / `send-keys`; 각 Promise는 일치하는 `input-accepted`로 완료, `error`나 종료 시 거부 |
| `Stream.attachImage` | 웹 연결의 `POST /api/pane/image`; Promise는 성공 응답을 받으면 완료하고 오류나 연결 종료 시 거부 |
| `Stream.resize` / `Stream.ack` / `Stream.close` | `resize` / `pty-ack` / `detach` |
| `Stream.ended` | `pty-exit.reason` 및 Close 코드에서 `StreamEnd` 값으로 변환 |
