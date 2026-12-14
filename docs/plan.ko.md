# beardr 계획 (초안, 2026-12-04)

beardr(bear + herdr)는 herdr의 최소 클라이언트다. 저장소 위치는 `~/workspace/development/beardr`다.

## 목표

herdr 패널을 원격에서 보고 입력하는 **최소 클라이언트**를 만든다. Ovis(herdr-web-ui)는 기능이 계속 붙으면서 쓰기 불편해졌으므로, 이 클라이언트는 터미널과 단축키 입력에만 집중한다.

- 터미널 렌더러는 ghostty-web을 쓴다.
- pi에 맞춰 최적화한다. Claude Code와 Codex도 쓸 수 있게 하지만 우선순위는 pi다.
- Android 앱을 먼저 만들고, 같은 프런트엔드로 iOS 앱과 웹 브라우저를 지원한다.
- 앱은 Tailscale 위에서 SSH 공개키로 호스트에 직접 연결하고, 설정은 호스트가 띄운 QR을 스캔해서 끝낸다.
- 웹은 호스트의 최소 게이트웨이에 붙고, 설정은 페어링 코드 QR로 끝낸다.

## 범위

### 넣는 것

- 호스트·워크스페이스·탭·pane 목록과 읽기 전용 미리보기, 응답이 필요한 pane으로 이동한 뒤 원래 pane으로 복귀
- 웹과 Android에서 터미널 출력 검색과 마지막 pi 답변의 시작 위치로 이동. 검색만 할 때는 스크롤을 바꾸지 않는다. 이동하려면 입력권이 필요하고, 답변 시작점을 판별할 수 없으면 이동하지 않는다.
- Tailscale로 연결한 게이트웨이 PC에서 허용한 localhost 페이지를 별도로 인증한 주소로 열기
- 기존 워크스페이스에서 새 탭 만들기, pane을 오른쪽이나 아래로 분할하기, 탭과 이웃 pane 사이를 이동하기
- 선택한 pane의 터미널 화면(`herdr terminal attach`). Android 태블릿·폴더블에서는 목록에서 두 번째 pane을 골라 나란히 볼 수 있다. 탭한 pane에 키보드와 키 바가 연결되며, 접으면 그 pane만 남는다.
- 키 바: Esc, Tab, ^C, Ctrl/Alt/Shift 고정, 화살표, Enter. 에이전트별 프리셋과 사용자 편집(추가·삭제·순서·사용자 조합)
- pi `keybindings.json` 반영
- 한글 입력(Ovis에서 고친 경우를 모두 포함)
- 앱: QR 페어링, 기기 안 SSH 키, 호스트 키 고정, 재연결. 같은 게이트웨이에 LAN과 Tailscale을 따로 페어링했다면 LAN을 먼저 시도한다. 경로를 전환해 복원한 연결은 입력권을 자동으로 가져오지 않는다.
- Android 일반 푸시(응답 필요, 완료)와 [pi 확장을 통한 요청별 승인·거절](approval.ko.md)
- 웹: Tailscale serve 신원, 6자리 코드·QR 페어링, 기기 해지, pane의 입력 대기와 작업 완료를 알리는 웹 푸시

### 넣지 않는 것

Ovis에 있는 아래 기능은 넣지 않는다. 필요해지면 사용자 승인을 받은 뒤 따로 계획한다.

- 채팅 보기, 에이전트별 프롬프트 처리, 대기 메시지 큐
- 파일 보기, diff, 파일 검색
- 사용량 표시, 음성 입력
- 워크스페이스·워크트리 생성과 관리, 원격 PC 설치 마법사
- 입력 줄(Input line) 모드, 테마 선택

## 고정된 결정 (2026-12-04 사용자 결정)

| 항목 | 결정 |
|---|---|
| 터미널 | ghostty-web을 포크해서 Ghostty v1.4.0 / libghostty-vt 1.0.x로 다시 빌드한다 |
| 대상 | Android 먼저, 같은 코드로 iOS와 웹 (2026-12-06: Android는 아래 네이티브 앱으로 바꾼다) |
| Android 앱 (2026-12-06) | Tauri 2(WebView) 대신 Kotlin + NDK 네이티브 앱을 이 저장소에 만든다. 터미널 코어는 libghostty-vt(Ghostty 1.4.0, Android 빌드 확인)를 `.so`로 넣고, 화면은 GLES 3 렌더러로 직접 그린다. 연결은 웹과 같은 beardr 게이트웨이를 쓴다. herdr-terminal-android의 렌더러·글꼴·한글 IME·키바·Keystore 코드는 옮겨 와 고친다. iOS와 데스크톱 앱은 이후에 정한다 |
| 기본 연동 (2026-12-06) | 다른 사람이 설치해 쓰는 것을 전제로 설치·접속 경로·페어링·원격 머신 공유·기본값을 다시 설계한다. 개인 설정을 기본값으로 넣지 않고, 접속 경로는 Tailscale·LAN(앱 전용)·사용자 도메인을 모두 지원하며, 릴리스 실행 파일로 설치하고, Android 앱은 Google Play에 배포한다. 자세한 내용은 [`onboarding.ko.md`](onboarding.ko.md) |
| 앱 푸시 (2026-12-06) | 네이티브 앱은 Web Push를 받지 못하므로 FCM을 쓴다. 게이트웨이는 개발자가 운영하는 푸시 중계 서버로 보내고, 중계 서버가 FCM으로 전달한다. 중계 서버의 위치와 내용 암호화는 3단계(앱 푸시) 전에 정한다 |
| 화면 | pane 목록 + `herdr terminal attach` (herdr TUI 전체를 띄우지 않는다) |
| 탭과 pane 제어 | 워크스페이스 옆 ＋로 새 탭을 만들고, pane을 길게 눌러 해당 pane을 기준으로 탭을 만들거나 분할한다. 이 명령은 PC의 herdr에서 pane을 만들고 beardr의 선택 화면에 새 pane을 연다. Android의 나란히 보기는 기존 pane 두 개를 표시하며 새 pane을 만들지 않는다. 닫기는 확인 후 실행한다. |
| herdr 단축키 | 키 바의 `herdr` 버튼과 물리 키보드로 같은 명령을 실행한다. 호스트의 단축키와 pi 키가 겹칠 수 있어 물리 키보드에서 단축키를 가로채는 설정은 기본으로 끈다. 한글 조합과 붙여넣기는 명령으로 처리하지 않는다. |
| 앱 페어링 | herdr-terminal-android의 `herdr-mobile pair`와 `herdrpair:v1` 형식을 재사용한다 |
| 웹 | 호스트에 최소 WebSocket 게이트웨이를 새로 작성한다. 인증과 흐름 제어는 Ovis 설계를 따른다 |
| 게이트웨이 런타임 | Rust. 앱과 SSH·페어링 코드를 공유하고 실행 파일 하나로 만든다 |
| 호스트 배포 (2026-12-05) | Ovis처럼 herdr 플러그인으로 묶는다. 저장소에 `herdr-plugin.toml`을 두고, herdr가 켜질 때 게이트웨이를 띄우며, start·stop·status 동작과 "Phone setup" pane(페어링 코드·QR)을 둔다. 설치할 때 호스트에서 소스를 빌드한다(Rust cargo와 Node 필요) |
| herdr 플러그인 제목 (2026-12-06) | 같은 PC에서 Ovis의 「Phone setup」과 구분할 수 있도록 beardr의 동작과 pane 제목 앞에 `beardr: `를 붙인다. 연결 설정은 「beardr: Phone setup」으로 표시한다 |
| 단계 순서 (2026-12-05) | 4단계(웹 게이트웨이)를 2단계(Android 앱)보다 먼저 하고, 계획의 4단계 범위를 처음부터 모두 만든다 |
| 호스트 도우미 | 이 저장소에 `herdr-mobile pair`와 같은 형식의 명령을 두고, 웹 페어링 코드·QR도 함께 맡긴다 |
| 에이전트 | pi 우선. Claude Code와 Codex는 기본 동작을 보장한다 |
| 이름 | beardr (bear + herdr) |
| 키 바 | 호스트의 pi `keybindings.json`을 반영하고, 사용자가 키 바를 편집할 수 있게 한다 |
| 인라인 이미지 (2026-12-05) | herdr gen-1 `remote-client-bridge`의 `SurfaceGraphicsScene`(`direct_graphics:false`)으로 이미지와 배치만 따로 받아 ghostty-web 화면 위에 그린다. 화면 글자는 계속 `terminal attach`로 받는다. 실험 기능이며 로컬과 허용된 원격 pane에서 기본으로 켠다. 설정에는 herdr 0.9.5에서 확인한 부작용을 안내하고, 사용자가 끈 설정은 다시 열어도 유지한다. 꺼 둔 동안은 `PI_IMAGE_PROTOCOL=none`을 안내한다 |
| Kitty 이미지 저장소 한도 (2026-12-05) | ghostty-web 포크의 기본값은 화면마다 64MB이며 옵션으로 바꿀 수 있다. 브라우저 쪽 비트맵 메모리도 터미널마다 64MB(옵션)로 제한한다. 한도는 항목마다 따로 걸리므로(주·대체 화면 저장소, APC 버퍼, 전송·디코딩 버퍼) wasm 메모리는 최악의 경우 300MB를 넘을 수 있고 다시 줄지 않는다. 2단계에서 모바일 WebView로 실측한다 |
| Kitty 검토 지적 (2026-12-05) | `kitty-graphics` 검토의 P1·P2를 모두 고치고 빠진 시험을 채운다 |

## 배경 사실

- Ghostty에는 3.x가 없다. 최신은 v1.4.0(2026-10-27)이고 libghostty-vt는 vt-1.0.2(2026-11-24)다.
- ghostty-web 0.4.0(npm latest)은 Ghostty 2025-12-01 커밋(v1.2.3과 v1.3.0 사이)에 `patches/ghostty-wasm-api.patch` 하나를 얹어 빌드한다. 공식 wasm 배포는 없다.
- ghostty-web의 한글 IME는 이슈 #119로 열려 있다. `lib/input-handler.ts`는 한 글자 keydown을 바로 보내고, `insertReplacementText`를 새 입력으로 보내며, `compositionend.data`를 그대로 쓴다.
- `herdr terminal attach`는 원시 VT 바이트를 내보내므로 ghostty-web에 그대로 넣을 수 있다. herdr의 gen-1(`remote-client-bridge`)은 셀 프레임을 보내므로 쓰지 않는다.
- `herdr terminal attach`는 한 클라이언트만 붙는다. 다른 클라이언트가 `--takeover`로 가져가면 독립 실행한 attach는 끝난다. herdr TUI는 연결을 유지한다(Ovis `docs/remote-pcs.md`, herdr 0.9.3 확인).
- Windows 호스트의 herdr에는 `terminal attach`가 없다(herdrdev/herdr#4821). 지원 호스트는 Linux와 macOS다.
- `herdr pane list`는 JSON으로 `pane_id`, `tab_id`, `terminal_id`, `label`, `agent_status`를 준다(herdr 0.9.5 확인).

## 구조

```
                       ┌──────────── 공통 프런트엔드 (TypeScript) ────────────┐
                       │ ghostty-web 포크 · 한글 입력부 · 키 바 · pane 목록     │
                       │            Transport 인터페이스                        │
                       └───────────────┬───────────────────────┬──────────────┘
                                       │                       │
              Tauri 2 앱 (Android/iOS) │                       │ 웹 브라우저
              Rust: russh + 페어링     │                       │ WebSocket
                                       │ SSH (Tailscale)       │ HTTPS (tailscale serve)
                                       ▼                       ▼
                       호스트: sshd ─▶ herdr CLI      호스트: 최소 게이트웨이 ─▶ herdr CLI
```

2026-12-06부터 Android는 위 Tauri 경로 대신 네이티브 앱(Kotlin + NDK, libghostty-vt, GLES 3)이 웹과 같은 게이트웨이에 HTTPS·WebSocket으로 붙는다. 공통 프런트엔드는 웹 전용이 된다. 자세한 내용은 '앱 경로 (Android 네이티브)'에 있다.

### Transport 인터페이스

1단계에서 정한 형태다(2026-12-05, 전문은 `frontend/src/transport.ts`).

```ts
interface Transport {
  listPanes(): Promise<PaneInfo[]>;             // herdr pane list. PaneInfo에 호스트(linux, macos, wsl)가 들어 있다
  attach(hostId: string, terminalId: string, cols: number, rows: number,
    opts: { takeover?: boolean }): Stream;
  readKeybindings(hostId: string, path?: string): Promise<string | null>; // 파일이 없으면 null
}

interface Stream {                                // 모든 동작은 이 attach 하나에만 적용된다
  output: AsyncIterable<{ data: Uint8Array; offset: number }>;
  inputReady: Promise<boolean>;                  // input-ready 전에는 입력을 막는다
  ended: Promise<StreamEnd>;                     // normal, takeover, flow-control(4008), pty-exit, error
  write(data: string): Promise<void>;            // 원시 바이트
  sendKeys(keys: readonly string[]): Promise<void>; // herdr 논리 키
  resize(cols: number, rows: number): void;
  ack(offset: number): void;                     // 화면에 반영한 출력까지. 앱은 SSH 창 크기로 대신할 수 있다
  close(): void;
}
```

- `write`와 `sendKeys`는 한 대기열에서 부른 순서대로 보내고, 앞 입력이 수락된 뒤 다음 입력을 보낸다. 연결이 끊기면 보내지 못한 입력은 버리고 자동으로 다시 보내지 않는다.
- 웹 게이트웨이(2026-12-05 결정): herdr 0.9.5의 attach는 원시 입력이 pane에 도착했는지 알려 주지 않아, attach PTY로 보낸 글자 뒤의 논리 키가 먼저 도착하는 일이 측정됐다(`spike/herdr-input-order.ko.md`). 그래서 일반 입력은 `pane.send_text`, 붙여넣기는 `pane.send_input`, 논리 키는 `pane.send_keys`로 보내 herdr의 같은 pane 입력 큐에서 순서를 지킨다. 보내기 전에 `pane.get`으로 스크롤 위치를 보고 맨 아래가 아닐 때만 `pane.scroll`한다. herdr가 attach에서 직접 해석하는 입력(수식키 없는 PgUp·PgDn, 마우스, 포커스 보고, Ctrl+B 접두키와 그다음 입력)만 attach PTY로 보내며, 이 예외 입력과 소켓 입력 사이의 순서는 보장하지 않는다. `input-accepted`는 herdr 큐가 받았거나 PTY에 썼다는 뜻이고 pane 프로그램이 읽었다는 뜻은 아니다. 앱(SSH) Transport도 같은 분류를 따를지는 2단계에서 정한다.

### 앱 경로 (Android 네이티브, 2026-12-06)

- 연결: 게이트웨이의 `/api/ws`(터미널 바이트·입력·ACK)와 `/api/graphics`(Kitty 이미지 장면)를 그대로 쓴다. 기기 인증은 웹과 같은 페어링 코드·QR이며, 앱은 QR을 카메라로 읽는다.
- 터미널 코어: libghostty-vt C API(`ghostty_terminal_*`, `ghostty_render_state_*`, `ghostty_kitty_graphics_*`, `ghostty_key_encoder_*`)를 얇은 JNI로 감싼다. 바이트 해석과 바뀐 행 계산은 네이티브 쪽에서 하고, Kotlin에는 그릴 정보만 넘긴다. 2026-12-06 `zig build -Demit-lib-vt -Dtarget=aarch64-linux-android`(NDK r28c)가 성공했다. strip 뒤 2.1MB, 16KB 페이지 정렬, `libc`·`libm`만 의존한다.
- 렌더러: Ghostty의 OpenGL 렌더러는 데스크톱 GL 4.3(`#version 430 core`)이라 쓰지 않는다. 바뀐 행만 다시 올리는 GLES 3 렌더러를 만든다.
- 입력: 자체 `InputConnection`으로 한글 조합을 처리하고, 키보드는 입력 영역을 누를 때만 연다.
- 오류 추적: 연결 단계(주소, TLS, 인증, 게이트웨이 버전, herdr)마다 오류 코드와 해결 안내를 보이고, `ApplicationExitInfo`로 네이티브 크래시를 모으며, 앱 안 로그를 공유 시트로 내보낸다. 릴리스마다 심볼 파일을 보관한다.
- 처음 쓰는 사람: herdr 플러그인 설치 → **beardr: Phone setup**의 QR → 앱 스캔 → 연결 진단 → pane 목록. Tailscale이 필요한 점을 앱과 README에서 안내한다.

### 예전 앱 경로 (Tauri 2, 2026-12-06 Android 네이티브로 대체)

- Rust 코어에서 herdr-terminal-android의 `herdr-ssh`와 `herdr-pairing`을 가져온다(라이선스 MIT). 인라인 이미지를 받기 위해 `herdr-gen1`(Apache-2.0)도 필요한 부분만 가져오고 고지를 남긴다.
- `herdr-ssh`에 PTY 채널(`request_pty`, `window_change`)을 추가한다. 목록은 exec 채널로 `herdr pane list`를, 화면은 PTY 채널로 `herdr terminal attach <terminal_id>`를 실행한다.
- 개인키: Android는 Keystore 키로 암호화해 앱 저장소에, iOS는 Keychain에 둔다.
- QR 스캔은 Tauri barcode-scanner 플러그인을 쓰고, URI 붙여넣기를 대체 경로로 둔다.
- 호스트 키는 QR의 지문으로 고정하고, 맞지 않으면 공개키 인증 전에 끊는다. TOFU로 대체하지 않는다.
- iOS는 백그라운드에서 연결이 끊기므로 앞으로 돌아올 때 다시 연결한다.

### 웹 경로 (최소 게이트웨이)

Ovis 설계에서 터미널에 필요한 부분만 가져온다.

- 기본은 `127.0.0.1` 바인드. 밖에서는 `tailscale serve`를 거쳐 들어온다.
- 인증
  - 신규 설치와 기존 설치의 업데이트에서는 소유자 기기도 기본으로 QR 또는 코드로 페어링한다. 호스트 CLI로 Tailscale 소유자 자동 인증을 켜야 조건을 충족하는 소유자 기기가 페어링 없이 접근할 수 있다. 신원은 `Tailscale-User-Login` 헤더만 믿지 않고 tailscaled LocalAPI `whois`로 확인하며, 요청은 tailscale serve만 보낼 수 있는 경로로 받는다(2026-12-05 보안 검토)
  - 그 밖의 기기는 10분 유효 6자리 코드(5회 틀리면 폐기)로 페어링, HttpOnly 쿠키 유지, 해지 가능
  - QR에는 serve HTTPS 주소와 페어링 코드를 담는다
- 터미널
  - `herdr terminal attach`를 PTY로 실행하고, 같은 pane을 보는 브라우저는 attach 하나를 공유한다
  - ACK 흐름 제어: 미확인 256 KiB에서 PTY 읽기 정지, 64 KiB 이하에서 재개, ACK가 2초 이상 멈춘 클라이언트는 4008로 종료, 재접속 때 최근 128 KiB 재전송
  - 정할 것(2026-12-05 검토): 1단계 프런트엔드는 ghostty-web의 write callback 뒤에 ACK를 보낸다. 이 callback은 `requestAnimationFrame`으로 불리므로 탭이나 WebView가 숨겨지면 ACK가 멈추고 4008로 끊길 수 있다. 게이트웨이를 만들 때 wasm에 동기로 쓴 직후 ACK하거나 `document.hidden`일 때의 ACK 방식을 정한다
  - 출력이 멈춘 동안에도 입력과 Ctrl+C는 전달한다
- WebSocket 메시지는 `attach`, `detach`, `input`, `resize`, `pty-ack`, `take-over`, `focus-pane` / `snapshot`, `pty-data`, `pty-exit`, `input-ready`, `error`로 한정한다.
- Rust로 작성한다. PTY 라이브러리(예: portable-pty)는 출력 읽기를 멈출 수 있어야 한다. Ovis가 Bun.Terminal 대신 node-pty를 쓴 이유도 출력 pause였다.

### 한글 입력부

Ovis의 `patches/@xterm%2Fxterm@5.5.0.patch`는 xterm 내부에 묶여 있으므로, 동작을 이벤트 순서 단위로 ghostty-web 포크의 입력부에 다시 구현한다(Ovis, xterm, xterm PR #6090 모두 MIT, 출처 고지).

| 경우 | 출처 |
|---|---|
| 빠른 조합에서 커밋 유실 방지: 대기열과 오프셋 추적, DOM의 실제 텍스트 사용 | xterm #6089, Ovis #334 |
| Gboard에서 조합 없는 Backspace 뒤 편집기 문맥 초기화 | xterm #3600, Ovis #334 |
| macOS Safari의 composition 없는 `insertReplacementText` 조합 | Ovis #524, #1363 |
| iPad 하드웨어 키보드의 한글 keydown을 편집기에 넘기기 | Ovis #938 |
| iPhone 화면 키보드(keyCode 0) | Ovis #1327 |
| iOS ⌫ 길게 누르기 반복(편집 영역에 공백 하나 유지, `pre-wrap`) | Ovis #1325 |
| 조합 중인 글자를 셀 위에 표시(ghostty-web은 숨겨진 1px 영역에 맡김) | ghostty-web #97, #119 |
| pane을 바꿀 때 조합 중인 글자가 새 pane으로 가지 않게 취소 | Ovis #524 |

표시 쪽도 확인한다.

- herdr의 글자 폭과 Ghostty 폭 표가 이모지, 결합 문자, 한글 자모에서 일치하는지(Ovis `src/lib/terminalWidths.ts` 참고)
- 분해된 한글(NFD)이 한 음절로 보이는지(Ovis `src/lib/terminalGlyphs.ts` 참고)

## pi 최적화

근거: pi 1.8.0 `docs/keybindings.md`, `docs/terminal-setup.md`, Ovis `docs/terminal-input.md`.

### 수식키 전달

pi의 주요 단축키는 수식키가 붙은 Enter·Tab·화살표다(Shift+Enter 줄바꿈, Alt+Enter 후속 메시지, Shift+Tab 생각 수준, Alt+Up 대기 메시지 복원, Ctrl+Shift+Up/Down 메시지 이동). 이 키들은 Kitty 키보드 프로토콜이 있어야 Enter와 구별된다. herdr의 attach 경로는 Kitty 키보드 모드를 일부만 전달하므로, 클라이언트가 원시 바이트로 인코딩하면 pi가 받지 못할 수 있다.

- Ovis처럼 수식키 조합은 herdr에 논리 키 이름으로 보낸다(`herdr pane send-keys <pane> shift+enter`와 같은 의미). herdr가 pane의 키보드 모드에 맞춰 인코딩한다.
- 앱은 키마다 프로세스를 띄우지 않도록 SSH의 Unix 소켓 포워딩(`direct-streamlocal@openssh.com`)으로 herdr 소켓 API에 직접 연결하는 방법을 스파이크에서 확인한다. 게이트웨이는 호스트에서 소켓에 바로 연결한다.
- 일반 글자와 IME 커밋, 붙여넣기는 attach 입력으로 그대로 보낸다.
- 예외(2026-12-05 확인): herdr 0.9.5의 `send-keys`는 Home, End, PageUp, PageDown, Insert, Delete, Clear 이름을 받지 않는다. Clear를 뺀 여섯 키는 수식키가 있든 없든 attach 입력으로 CSI(예: `\x1b[5~`, `\x1b[5;5~`)를 보낸다. 격리 실측에서 대체 화면(pi 전체 화면)은 14개 모두 그대로 도착했다. 기본 화면에서는 수식키 없는 PgUp/PgDn만 herdr가 자체 스크롤로 사용한다. Clear는 보낼 방법이 없어 비활성으로 표시한다.
- Ctrl/Alt/Shift 고정은 화면 키보드로 친 한 글자에도 적용해 논리 키로 보낸다(Ovis 규칙). 붙여넣기와 조합 중인 입력에는 적용하지 않는다. 비라틴 자판의 단축키는 물리 키 위치(`event.code`)로 보정한다.
- macOS Option(2026-12-05 사용자 결정, Ovis 방식): 고정한 수식키나 Ctrl·Command 없이 Option으로 문자를 입력하면 자판이 만든 문자(예: 독일어 자판의 `@`)를 원시 입력으로 보낸다. Enter·Tab·화살표처럼 문자를 만들지 않는 키와 키 바에서 Alt를 고정한 경우는 Alt 조합으로 보낸다. Mac에서 Option+글자 pi 단축키는 Alt 고정으로 대신한다.

### 키 바 프리셋

`herdr pane list`의 `agent` 값(`pi`, `claude`, `codex`)으로 pane마다 키 바 프로필을 바꾼다. 아래는 각 프로필의 초기값이며, 사용자가 편집할 수 있다.

| 에이전트 | 키 바 (기본값 기준) |
|---|---|
| pi | Esc, ^C, Shift+Enter(줄바꿈), Ctrl/Alt/Shift 고정, ←/↓/↑/→ |
| Claude Code, Codex | 임시값: 셸 프리셋에 Shift+Tab을 더한다. 개발 호스트에 두 CLI가 없어 기본 단축키를 확인하지 못했다(2026-12-05). 확인한 뒤 정한다 |
| 셸과 기타 | Esc, Tab, ^C, Ctrl/Alt/Shift 고정, 화살표, Enter |

### pi `keybindings.json` 반영

- pi 동작 버튼은 키가 아니라 동작 이름(예: `app.thinking.cycle`, `app.message.followUp`, `tui.input.newLine`)을 가리킨다. Esc는 pi 동작이 아닌 일반 키 버튼이다.
- 연결할 때 호스트의 `~/.pi/agent/keybindings.json`을 읽어 동작마다 실제 키를 정한다. 파일이 없거나 동작이 빠져 있으면 pi 기본값을 쓴다. 값이 목록이면 첫 키를 쓴다. pi 기본값은 호스트 플랫폼마다 다르므로(WSL은 후속 메시지 `ctrl+q` 등) Transport가 알려 주는 플랫폼(linux, macos, wsl)에 맞춰 고른다.
- 빈 목록으로 꺼 둔 동작의 버튼은 비활성으로 표시하고 이유를 보여 준다.
- pi 에이전트 디렉터리를 바꾼 호스트를 위해 호스트 프로필에 경로를 지정할 수 있게 한다. 파일을 다시 읽는 시점은 연결할 때와 사용자가 새로고침할 때다.
- pi 키 문법(`ctrl+shift+x`, `super+k` 등)을 herdr 논리 키 이름으로 변환하는 표를 만들고, herdr가 받지 않는 키는 버튼에 표시한다.

### 키 바 편집

- 프로필(pi, Claude Code, Codex, 셸과 기타)마다 버튼을 추가·삭제하고 순서를 바꿀 수 있다.
- 버튼 종류: 단일 키, 사용자 조합(예: Ctrl+W), Ctrl/Alt/Shift 고정 버튼, pi 프로필에서는 pi 동작 이름. 버튼 이름은 바꿀 수 있다.
- 초기값으로 되돌리기를 둔다.
- 편집 내용은 기기마다 저장한다(앱은 앱 저장소, 웹은 브라우저 저장소). 호스트에 저장해 기기 사이에 공유하는 기능은 넣지 않는다.
- 길게 눌러 반복하는 키(화살표, ⌫, PgUp/PgDn)와 수식키 고정 동작은 Ovis `docs/terminal-input.md`의 규칙을 따른다.

### 확인할 것

- pi 전체 화면 모드는 마우스 보고를 켜고 화면 스크롤을 직접 처리한다. 터치 드래그를 휠 보고로 바꿔 보낼지, PgUp/PgDn 키로만 처리할지 스파이크에서 정한다.
- IME 조합 글자의 표시 위치는 실제 커서 위치에 의존한다. pi는 기본적으로 자체 커서를 그리므로, attach 스트림의 커서 위치가 입력 위치와 맞는지 확인한다. 맞지 않으면 `PI_HARDWARE_CURSOR=1`(pi `docs/terminal-setup.md`)을 안내한다.
- 인라인 이미지: herdr는 Kitty 그래픽 질의에 직접 OK로 답하지만 attach 스트림에는 그래픽을 넣지 않는다(herdr-terminal-android `docs/feasibility.ko.md`, herdrdev/herdr#5408). 그래서 gen-1 연결을 하나 더 열어 `SurfaceGraphicsScene`만 받는다(2026-12-05 사용자 결정).
  - 스파이크 결과(`spike/NOTES.ko.md`, herdr 0.9.5): 비활성 연결에는 그래픽이 오지 않는다. 활성화하면 `tab.focus` 없이도 공유 레이아웃 크기가 선언한 크기로 바뀌고, 배경 탭에 `tab.focus`를 부르면 API 포커스와 옆 pane의 PTY 크기도 바뀐다. attach의 크기와 연결은 유지된다. 작은 크기를 선언하면 pane 표시 영역이 잘려 이미지가 scene에서 빠진다.
  - 로컬과 허용된 원격 pane에서 기본으로 이미지를 표시하되, 설정에서 위 부작용을 알리고 기능을 끌 수 있게 한다. 비활성 탭에서도 원격으로 보는 pane의 이미지를 볼 수 있도록, 웹과 Android에서 pane을 직접 열거나 그 pane의 입력권을 가져오면 herdr에서 해당 탭에 포커스를 맞춘다. 2026-12-08 사용자 결정 57a는 탭을 자동으로 바꾸지 않던 이전 결정을 바꿨고, 결정 61b는 자동 재연결 때 탭을 바꾸지 않도록 범위를 좁혔다. pane을 직접 고르거나 다시 시도하거나 입력권을 직접 가져오면 포커스를 맞춘다. 같은 pane을 다시 고르면 연결을 유지한 채 포커스만 맞춘다. 앱 실행·수동 새로고침 직후 마지막 pane을 복원하거나 대체 pane을 처음 열 때도 포커스를 맞춘다. 자동 소켓 재연결, 백그라운드 복귀, 렌더러 복구, 원격 머신이 늦게 허용되어 이뤄지는 복원, 웹 자동 새로고침 뒤 복원에서는 탭을 바꾸지 않는다. 포커스를 허용한 연결만 관찰자가 자동 승격될 때 탭을 바꾼다. 앱은 게이트웨이가 `attach-focus` 지원을 알렸을 때만 포커스 제어를 요청한다. 이미지 표시를 꺼도 적용한다. 데스크톱 탭과 옆 pane의 PTY 크기가 바뀔 수 있으며, 여러 클라이언트가 다른 탭의 pane을 직접 열면 마지막으로 연 쪽이 포커스를 가져간다.
  - placement는 탭 surface 좌표이므로 `panes[].inner_rect` 원점을 빼서 attach 좌표로 바꾼다. scrollback은 서버가 이미 반영한다.
  - 구현 때 정할 것: 켤 때 선언할 surface 크기(기존 레이아웃 크기를 그대로 선언하면 바뀌지 않는지), ghostty-web에 밖에서 받은 이미지와 배치를 그리는 API, 웹 게이트웨이의 그래픽 메시지.

## 단계와 완료 기준

### 0. 스파이크 (데스크톱)

- `herdr-ssh`에 PTY 채널을 붙인 Rust CLI가 격리 herdr 세션의 `herdr terminal attach` 출력을 받아 ghostty-web 데모 페이지에 그린다.
- 창 크기 변경, Ctrl+C, 한글 출력이 반영된다.
- 격리 세션의 pi에서 Shift+Enter, Alt+Enter, Shift+Tab이 각각 줄바꿈, 후속 메시지, 생각 수준 변경으로 동작한다(논리 키 경로).
- SSH Unix 소켓 포워딩으로 herdr 소켓 API에 연결되는지 확인한다.
- ghostty-web 포크를 Ghostty v1.4.0으로 올려 wasm을 빌드한다. Zig 버전과 패치 충돌 여부를 기록한다.
- (2026-12-05 추가, 완료) 격리 세션에서 attach와 gen-1 그래픽 연결을 함께 열어 그래픽 수신, 좌표, 크기·포커스 부작용을 확인했다(`spike/NOTES.ko.md`). 이미지를 표시하는 동안 공유 레이아웃과 다른 pane의 PTY 크기가 어떻게 바뀌는지는 구현 단계의 완료 기준에 넣는다.

### 1. 공통 프런트엔드

- pane 목록, 터미널, 키 바가 Transport 가짜 구현으로 동작한다.
- 키 바 편집(추가·삭제·순서·사용자 조합·되돌리기)이 저장되고 다시 열어도 유지된다.
- 가짜 `keybindings.json`(키 변경, 빈 목록, 파일 없음)에 따라 pi 버튼이 보내는 키가 바뀐다.
- 박스 문자, 트루컬러, 한글 폭, 이모지가 herdr 화면과 어긋나지 않는다.

### 2. Android 앱 (2026-12-06 네이티브로 변경)

- 스파이크: libghostty-vt + JNI + GLES 3로 게이트웨이의 pane 하나를 그리고, 한글 입력과 스크롤 성능을 실기기에서 잰다.
- 앱 QR 스캔으로 게이트웨이 페어링이 끝나고, 실패하면 단계별 오류 코드와 안내가 보인다.
- 다른 클라이언트가 가져간 경우의 안내와 다시 가져오기가 동작한다.
- 연결이 끊기면 다시 연결한다.
- arm64-v8a, x86_64 `.so`가 16KB 페이지 정렬이다.
- 앱 푸시: 중계 서버와 FCM으로 blocked·done 알림이 온다.

### 3. 한글 입력부

- Ovis의 재생 시험 3종(`terminal-safari-ime-regression.ts`, `terminal-ipad-ime-regression.ts`, `android-ime-regression.ts`)을 옮겨 통과한다.
- Gboard와 삼성 키보드 실기기에서 `한글`, `갑사`(받침 이동), 조합 중 Backspace, `가나다 ` → Backspace 2번 → `한글` → Enter가 정확한 바이트로 도착한다.

### 4. 웹 게이트웨이 (2026-12-05 사용자 결정으로 2단계보다 먼저)

- herdr 플러그인으로 설치하면 herdr와 함께 게이트웨이가 뜨고, "beardr: Phone setup" pane에 페어링 코드와 QR이 보인다.
- 프런트엔드에 WebSocket Transport를 넣고, '보안 후속 과제'의 붙여넣기 제어 문자 처리와 4단계 항목, 백그라운드 ACK 문제를 해결한다.
- `tailscale serve` 뒤에서는 본인 기기도 기본으로 QR 또는 코드로 페어링한다. 호스트 CLI에서 소유자 자동 인증을 켠 경우에만 조건을 충족하는 소유자 기기가 페어링 없이 들어온다. 직접 `/api/session`을 열면 401이다.
- 흐름 제어 기준(256/64 KiB, 4008, 128 KiB 재전송)을 시험으로 확인한다.

### 5. iOS 앱 (2026-12-06: 방식은 Android 네이티브 앱 이후에 정한다)

- Mac에서 Tauri 2 iOS 빌드, Keychain 보관, 백그라운드 복귀 재연결
- iPhone 화면 키보드와 iPad 하드웨어 키보드 한글 입력

## 보안 후속 과제 (2026-12-05 공개 전 보안 검토)

공개를 막지 않지만 해당 단계에서 처리한다.

- 2단계 전(실제 Transport를 붙이기 전): ghostty-web은 붙여넣은 텍스트를 걸러내지 않고 bracketed paste로 감싼다. 텍스트에 `\x1b[201~`가 들어 있으면 뒤의 글자가 명령처럼 실행된다. ESC 등 제어 문자를 없애거나 확인 창을 둔다(Ghostty `src/terminal/c/paste.zig` 참고).
- 2단계: 개인키와 암호를 메모리에서 지운다(zeroize). 페어링으로 추가하는 `authorized_keys` 줄의 주석을 beardr 이름으로 바꾸고 `restrict` 같은 제한 옵션을 검토한다. russh known_hosts 해석기는 `@revoked`를 무시하므로 앱은 지문 고정만 쓴다. 터미널 응답(DA, DSR 등)은 원격으로 가지만 클립보드(OSC 52) 읽기 콜백은 연결하지 않는다. russh를 통해 들어온 `rsa 0.9.10`(RUSTSEC-2023-0071)은 RSA 개인키를 거부하므로 노출 경로가 없다.
- 4단계: `Tailscale-User-Login` 헤더만 믿으면 같은 호스트의 다른 프로세스가 헤더를 위조할 수 있다. tailscale serve만 접근할 수 있는 경로(권한을 제한한 Unix 소켓 등)와 tailscaled LocalAPI `whois` 확인, WebSocket Origin 검사, CSP(`script-src 'self' 'wasm-unsafe-eval'`), 6자리 코드 시도 속도 제한을 정한다. `readKeybindings`의 경로는 pi 에이전트 디렉터리 안으로 제한한다.

## 위험

- 한글 IME: 브라우저와 키보드 조합마다 이벤트 순서가 다르다. 가장 큰 위험이다.
- Ghostty v1.4.0 재빌드: wasm 패치가 충돌하거나 Zig 버전이 바뀌었을 수 있다.
- 모바일 WebView: canvas 렌더 성능, 화면 키보드가 화면을 가리는 문제
- attach 독점: Ovis나 다른 클라이언트와 같은 pane을 놓고 서로 가져갈 수 있다.
- attach 때 pane 크기가 휴대전화 크기로 바뀐다.

## 공개와 운영 (2026-12-04 사용자 결정)

| 항목 | 결정 |
|---|---|
| 공개 시점 | 1단계(공통 프런트엔드) 완료 후. README대로 빌드하면 화면이 뜨는 상태에서 `zerodice0/beardr`(MIT)를 공개한다 |
| ghostty-web | GitHub에서 coder/ghostty-web을 포크해 공개한다. v1.4.0 업그레이드와 Kitty 이미지 그리기는 업스트림에 이슈로 먼저 제안하고 PR은 변경 하나씩 낸다. beardr는 포크를 빌드해 npm에 `@zerodice0/ghostty-web`으로 게시한 패키지를 쓴다(2026-12-05 사용자 결정) |
| herdr-ssh, herdr-pairing | herdr-terminal-android에서 복사하고 출처를 기록한다 |
| 워크스페이스 | 개발 호스트의 herdr 워크스페이스 `beardr`에서 관리한다. 작업별 변경은 worktree로 나누고 저장소 조율은 HAM main 하나가 맡는다 |

공개 전 점검(2026-12-05 모두 끝내고 공개했다):

- 커밋 기록에 비밀 값, 호스트 이름, tailnet 주소, 홈 경로가 없는지 확인하고 보안 검토를 받는다. 보안 검토 판정은 '조건부 공개 가능'이었고, 남은 과제는 '보안 후속 과제'에 있다.
- `THIRD_PARTY_NOTICES.md`: Ghostty(MIT), Wuffs(Apache-2.0), ghostty-web(MIT), Ovis(MIT), xterm PR #6090(MIT), herdr-terminal-android(MIT, `herdr-gen1`은 herdr에서 온 Apache-2.0).
- 기기 검증 위치: Android 에뮬레이터는 개발 호스트(Linux), iOS 빌드는 Mac.
- 이전 커밋에 남은 개발 호스트 이름은 커밋 기록을 다시 써서 지웠다.
- `frontend/package.json`의 ghostty-web 의존성 `file:../../beardr-ghostty-web`을 npm에 게시한 `@zerodice0/ghostty-web`의 고정 버전으로 바꾼다(2026-12-05 사용자 결정). 패키지에는 dist, wasm, 라이선스 고지(ghostty-web, Ghostty, Wuffs)가 들어가고, 패키지 메타데이터의 저장소는 공개한 포크를 가리킨다. 게시 뒤 새로 클론한 beardr가 README대로 빌드되는지 확인한다. 현재 고정 버전은 `0.4.0-beardr.3`이고 소스는 포크의 `beardr-release-3` 브랜치다. `.3`부터 캔버스 터치가 입력칸에 포커스를 주지 않으므로 beardr가 키보드 버튼·보이는 커서·pi 입력칸 탭에서만 직접 포커스한다.
- 남은 일: coder/ghostty-web에 Ghostty v1.4.0 업그레이드와 Kitty 그래픽을 이슈로 제안하는 일은 사용자 승인 뒤에 한다.

## 남은 질문

- 없음 (2026-12-05 기준)
