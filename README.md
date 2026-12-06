# beardr

beardr는 herdr의 pane을 원격에서 보고 입력하는 최소 클라이언트입니다. 웹 게이트웨이를 통해 실제 pane에 연결하거나, 호스트에 연결하지 않는 데모에서 녹화한 터미널 화면을 재생할 수 있습니다. 전체 계획은 [docs/plan.ko.md](docs/plan.ko.md)에 있습니다.

## 데모 실행

Git, Node.js 22.12 이상, npm이 필요합니다. 프런트엔드는 프레임워크 없이 TypeScript와 Vite로 구성했습니다.

터미널 렌더러는 [ghostty-web 포크](https://github.com/zerodice0/ghostty-web)를 빌드해 npm에 게시한 `@zerodice0/ghostty-web`을 사용합니다. 패키지에 라이브러리와 WASM이 들어 있으므로 포크를 따로 빌드할 필요가 없습니다.

```sh
git clone https://github.com/zerodice0/beardr
cd beardr/frontend
npm ci --ignore-scripts
npm run build
npm run dev
```

브라우저에서 Vite가 표시한 주소(기본값 `http://127.0.0.1:5173`)를 엽니다. 빌드 결과는 `frontend/dist/`에 있습니다. Vite 개발 서버에서는 가짜 Transport가 기본입니다. 빌드한 페이지를 데모로 열려면 주소 끝에 `?transport=fake`를 붙입니다.

## 게이트웨이 연결

게이트웨이가 제공하는 페이지는 기본적으로 WebSocket으로 연결합니다. 게이트웨이를 시작하는 방법은 [웹 게이트웨이 프로토콜](docs/gateway-protocol.md#시작과-인증)을 참고하세요. PC와 같은 소유자의 태그 없는 Tailscale 기기는 바로 연결됩니다. 그 외에는 PC의 herdr에서 **Phone setup**을 열고 QR을 스캔하거나 코드를 입력합니다. PC 소유자는 웹 화면의 **페어링된 기기**에서 연결을 해지할 수 있습니다.

Tailscale이 실행 중이고 beardr의 Serve 리스너가 없으면, herdr 시작 시 활성 pane이 있는 경우에 한해 **Phone setup**이 한 번 열립니다. 자동으로 열린 화면에서도 `yes`로 확인하기 전에는 Serve 설정을 바꾸지 않습니다.

**beardr gateway status**는 이미 설정된 Tailscale 접속 주소를 표시합니다. PC의 일반 터미널에서 설정하려면 `beardr-gateway phone`을 실행하세요. `status`와 마지막 빌드 명령의 성공 출력에 복사해서 실행할 수 있는 전체 경로가 나옵니다. 이 명령은 주소와 QR, 6자리 페어링 코드를 표시합니다. Serve 리스너를 추가하려면 대화형 터미널에서 `yes`로 확인해야 합니다. herdr 0.9.5의 설치 명령은 성공한 빌드의 출력을 표시하지 않습니다.

연결된 pane에 PNG, JPEG, GIF, WebP 이미지를 첨부하거나 붙여넣을 수 있습니다(최대 32 MiB). 허용된 SSH 머신에서는 원격 pane의 작업 폴더 아래 `.beardr/`에 저장하며, 그곳에 안전하게 저장할 수 없으면 경로를 입력하지 않습니다. 원격 머신의 비대화형 SSH 세션에서 `python3`를 실행할 수 있어야 합니다.

포크를 직접 수정해 시험하려면 로컬에서 포크를 빌드한 뒤 `frontend/package.json`의 `@zerodice0/ghostty-web` 버전을 `file:<포크 경로>`로 잠시 바꾸고 `npm install --ignore-scripts`를 실행합니다.

## 웹 알림

HTTPS로 게이트웨이에 연결한 뒤 **설정 → 알림 → 알림 켜기**를 누르고 브라우저에서 권한을 허용하세요. 구독을 등록하면 시험 알림을 보냅니다. Android Chrome에서는 앱을 설치하지 않아도 알림을 받을 수 있습니다. iOS에서는 16.4 이상에서 beardr를 홈 화면에 추가한 뒤, 홈 화면에서 실행한 웹 앱의 설정에서 알림을 켜야 합니다. 알림에는 pane 이름과 상태를 표시하며 터미널 출력은 보내지 않습니다.

pane이 입력을 기다리면 10초 뒤, 작업을 끝내면 60초 뒤 알립니다. 대기 중 어느 기기에서든 그 pane을 보고 있거나 다음 턴이 시작되면 이전 알림을 취소합니다. 입력을 기다리던 pane이 작업을 끝내면 입력 대기 알림 대신 작업 완료 알림을 예약합니다. 원격 머신에서는 5초마다 상태를 확인하므로 알림이 더 늦게 오거나 목록을 확인하는 사이에 끝난 상태 전이를 놓칠 수 있습니다. 알림을 누르면 탭을 열거나 기존 탭으로 이동해 해당 pane을 선택합니다.

게이트웨이는 브라우저 공급자의 푸시 서비스에 직접 HTTPS로 연결합니다. 등록할 수 있는 푸시 주소는 Google, Mozilla, Apple, Microsoft의 알려진 도메인으로 제한합니다. 호스트에서 게이트웨이를 빌드하려면 OpenSSL 개발 헤더와 `pkg-config`가 필요합니다.

## 키 바 사용

- 데모에서 **설정 → 키 바 단축키 → 키 바 편집**을 열고 pi 동작 `app.thinking.cycle`을 **생각 수준** 버튼으로 추가하면 호스트별 설정 차이를 볼 수 있습니다. `lab`은 설정 파일이 없어 `shift+tab`을 보내고, `review`는 `ctrl+shift+x`를 보냅니다. `quiet`은 해당 동작의 설정이 빈 목록이어서 버튼을 비활성으로 표시합니다. 비활성 버튼에 포커스를 두거나 누르면 이유를 확인할 수 있습니다.
- **설정 → 키 바 단축키 → 키 바 편집**에서 버튼을 추가하거나 이름과 순서를 바꾸고, 삭제하거나 기본값으로 되돌릴 수 있습니다. 변경 사항은 이 브라우저에 프로필별로 저장됩니다. 저장된 목록에 최신 기본값을 적용하려면 **기본값으로 되돌리기**를 누르세요. pi 프로필에서는 호스트별 설정 경로를 지정하고 설정 파일을 다시 읽을 수 있습니다. 데모는 기본 경로에 있는 가짜 설정만 읽습니다.
- Ctrl, Alt, Shift 고정 버튼은 다시 눌러 해제합니다. 고정한 수식키는 일반 키에만 적용되며, 저장한 조합이나 pi 동작과 섞이지 않습니다. pane을 바꾸면 고정 상태가 해제됩니다. 화살표와 일부 편집 키는 누르고 있으면 반복됩니다.
- 일반 문자와 붙여넣기는 원시 입력으로 전달하며, Shift+Enter와 같은 조합은 herdr 논리 키로 전달합니다. 가짜 Transport는 글자를 화면에 되돌려 쓰고, 받은 논리 키 이름을 `key›` 뒤에 표시합니다.
- macOS에서 고정한 수식키나 Ctrl·Command 없이 Option으로 문자를 입력하면 자판이 만든 문자를 그대로 보냅니다(미국 자판의 `å`, 독일어 자판의 `@` 등). Option+Enter나 Option+화살표처럼 문자를 만들지 않는 키는 Alt 조합으로 보냅니다. 키 바에서 Alt를 고정했을 때도 기존처럼 Alt 조합으로 보냅니다.

| pi 키 표기 또는 동작 | herdr v0.9.5 전송 |
| --- | --- |
| `escape`, `return`, `space`, `backspace` | `esc`, `enter`, `space`, `backspace` |
| `shift+enter`, `shift+tab`, `alt+enter` | 그대로 보냅니다. |
| `alt+ctrl+x`, `shift+ctrl+up`, `ctrl+super+k` | `ctrl+alt+x`, `ctrl+shift+up`, `ctrl+super+k`처럼 수식키 순서를 통일합니다. |
| `ctrl++`, `+` | `ctrl+plus`, `plus` |
| `a`–`z`, `0`–`9`, `f1`–`f12`, 방향키, 나머지 기호 | 키 이름을 그대로 보냅니다. |
| `home`, `end`, `pageUp`, `pageDown`, `insert`, `delete`, `clear` | Clear를 뺀 여섯 키는 수식키가 있든 없든 attach 입력의 CSI로 보냅니다. herdr 기본 화면에서는 수식키 없는 PgUp/PgDn을 herdr가 자체 스크롤로 씁니다. Clear는 전송할 수 없어 키 바에서 비활성으로 표시합니다. |

## 검증

```sh
cd frontend
npm test
npm run typecheck
npm run lint
npx playwright install chromium
npm run test:browser
```

브라우저 시험은 임시 Vite 서버를 띄우고 데스크톱(1440×900)과 휴대전화(390×844) 화면을 검사합니다. 휴대전화에서는 키 바를 오른쪽 끝까지 이동한 상태도 확인합니다. 스크린샷은 `spike/output/phase1-final/`에 저장하며 커밋하지 않습니다. 설치한 Chromium을 쓰려면 `CHROMIUM_PATH`에 실행 파일 경로를 지정합니다.

실제 연결 시험은 herdr 0.9.5, OpenSSL, Python 3, Chromium을 사용합니다. 저장소 루트에서 `cargo build --locked`, `npm --prefix frontend run build`, `npm --prefix frontend run test:gateway`를 차례로 실행합니다. 시험은 격리한 herdr 세션과 가짜 Tailscale LocalAPI로 주인 인증 및 기기 페어링을 확인합니다. 스크린샷과 서버 로그는 `spike/output/web-gateway/`에 저장하며 커밋하지 않습니다.

`frontend/fixtures/herdr-0.9.5.json`에는 격리된 herdr 세션의 `terminal attach` 출력과 `pane read` 참조값이 들어 있습니다. 브라우저 시험은 재생한 화면의 텍스트, 박스 문자, 트루컬러 및 한글·이모지의 셀 폭을 이 참조값과 비교합니다. 녹화를 갱신하려면 Linux에서 herdr 0.9.5를 PATH에 둔 뒤 저장소 루트에서 다음 명령을 실행합니다. 사용자 기본 세션에는 붙지 않습니다.

```sh
python3 frontend/scripts/record-fixture.py frontend/fixtures/herdr-0.9.5.json
```
