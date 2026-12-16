# beardr

beardr는 herdr의 pane을 원격에서 보고 입력하는 최소 클라이언트입니다. 웹 게이트웨이를 통해 실제 pane에 연결하거나, 호스트에 연결하지 않는 데모에서 녹화한 터미널 화면을 재생할 수 있습니다. 전체 계획은 [docs/plan.ko.md](docs/plan.ko.md)에 있습니다.

## 게이트웨이 설치

호스트에 herdr 0.9.5 이상, Git, HTTPS를 지원하는 curl, minisign이 필요합니다. Linux x86_64·aarch64와 macOS arm64·x86_64에 맞는 [GitHub 릴리스](https://github.com/zerodice0/beardr/releases)가 있으면 Rust나 Node.js를 설치할 필요가 없습니다. minisign은 OS 패키지 관리자로 준비하세요(예: `apt install minisign`, `brew install minisign`).

```sh
# vX.Y.Z를 GitHub Releases에서 확인한 태그로 바꿉니다.
herdr plugin install zerodice0/beardr --ref vX.Y.Z
```

설치기는 체크아웃에 포함된 공개키로 서명과 아카이브를 검증합니다. 서명, 체크섬, 버전, 플랫폼, 커밋이 일치하지 않으면 설치를 중단합니다. 아카이브가 없거나 다운로드 서버에 닿을 수 없을 때만 소스에서 빌드합니다. 이때 `rust-toolchain.toml`에 지정한 Rust와 Cargo, Node.js 22.12 이상과 npm, C 컴파일러, OpenSSL 개발 헤더가 필요합니다(Linux에서는 `pkg-config`도 필요합니다). 릴리스 태그가 아닌 커밋을 받았거나, 작업 트리에 수정이 있거나, Git 정보 없이 소스를 풀었다면 처음부터 소스를 빌드합니다. 개발 체크아웃에서는 `./scripts/install-plugin.sh`를 직접 실행할 수 있습니다.

### 소스 빌드에서 Android 앱 푸시 사용

herdr 플러그인으로 설치하거나 업데이트할 때 Android 앱 푸시가 필요하면, 게이트웨이 호스트의 `${XDG_CONFIG_HOME:-$HOME/.config}/beardr/push-relay-origin`에 푸시 중계 서버 주소를 한 줄로 저장한 뒤 설치 명령을 실행하세요. 다음 소스 업데이트에서도 이 파일을 읽습니다. 아래 주소는 예시이며, 사용할 중계 서버의 주소로 바꿔야 합니다.

```sh
(
  umask 077
  config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/beardr"
  mkdir -p "$config_dir" && printf '%s\n' 'https://relay.example.invalid' > "$config_dir/push-relay-origin"
)
```

`./scripts/install-plugin.sh`를 직접 실행한다면 파일 대신 환경 변수 `BEARDR_PUSH_RELAY_ORIGIN`으로 주소를 지정할 수도 있습니다. 환경 변수가 파일보다 우선하며, 빈 값을 명시하면 파일을 무시합니다. 주소에는 `https://`와 호스트만 쓰세요. 포트와 끝의 `/` 하나는 허용하지만 경로, 인증 정보, 쿼리, 프래그먼트는 허용하지 않습니다.

설정 경로가 끊어진 심볼릭 링크이거나 읽을 수 있는 일반 파일이 아니면 설치를 중단합니다. 주소가 없으면 소스 설치기는 Android 앱 푸시가 꺼진 상태로 빌드하며, 직접 실행한 경우 경고를 표시합니다. herdr 0.9.5는 성공한 빌드의 출력을 표시하지 않습니다.

주소는 빌드할 때 실행 파일에 포함되므로, 주소를 바꾸면 소스로 다시 설치해야 합니다. 이 설정은 이미 빌드된 릴리스에는 적용되지 않습니다. herdr 0.9.5의 `plugin update`는 같은 커밋을 다시 빌드하지 않으므로, 주소만 바꿨다면 소스 빌드 대상 ref를 지정해 `herdr plugin install`을 다시 실행하세요.

설치 또는 업데이트 후 새 게이트웨이를 시작하세요. `beardr-gateway status`에 `running`이 표시되고 `app_push_relay: This build has no app push relay`가 없는지 확인하세요. 이어서 `beardr-gateway doctor`에서 `app_push_relay: configured in this build`가 표시되는지 확인하세요.

배포용 키 설정과 태그 보호는 [릴리스 절차](docs/release.ko.md)를 참고하세요.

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

1. [위 설치 절차](#게이트웨이-설치)에 따라 herdr 플러그인을 설치하고, PC에서 Tailscale에 로그인하세요. Tailscale 관리 콘솔에서 MagicDNS와 HTTPS 인증서를 사용하도록 설정해야 합니다.
2. PC에서 herdr를 실행하고, PC 터미널에서 다음 명령을 실행하세요. PC의 herdr 안에 [**beardr: Phone setup**](#phone-setup을-여는-방법)이라는 플러그인 pane이 열립니다. 페어링 QR은 이 pane에 표시되며, 휴대전화 앱이나 웹에는 이 pane이 나오지 않습니다.

   ```sh
   herdr plugin action invoke phone --plugin io.github.zerodice0.beardr
   ```

   Tailscale에 연결되지 않았거나 Serve 설정을 읽을 수 없으면 pane에 원인과 해결 방법이 표시됩니다. 새 Serve 경로가 필요하면 추가할 주소와 대상을 먼저 보여 줍니다. `yes`로 확인하기 전에는 설정을 바꾸지 않습니다.
3. 휴대전화도 Tailscale에 연결한 뒤 PC에 표시된 QR을 스캔하세요. PC와 같은 Tailscale 계정의 기기도 기본적으로 페어링해야 합니다. QR을 스캔할 수 없다면 PC의 **beardr: Phone setup**에서 `code`를 입력해 6자리 코드를 발급받으세요.

**macOS Standalone에서 Tailscale Serve 사용:** **Phone setup → 1) Tailscale Serve**를 선택하세요. 기본 LocalAPI Unix 소켓이 없고 `BEARDR_TAILSCALED_SOCKET`도 지정하지 않았다면, 게이트웨이는 PATH 또는 macOS 앱 번들에서 실행 경로가 보호된 `tailscale` CLI를 찾습니다. 파일과 상위 디렉터리의 소유자와 쓰기 권한을 확인하며, 선택한 경로를 확인 화면에 표시합니다. Linux에서는 이 모드를 선택하지 않습니다. 기존 Unix 소켓에서 연결이나 권한 오류가 나면 CLI로 우회하지 않습니다. 실행 경로를 검사할 때 macOS의 `root:admin` 소유 디렉터리는 관리자 그룹에 쓰기 권한이 있어도 허용하지만, 실행 파일에는 이 예외를 적용하지 않습니다. 신뢰할 CLI도 저장된 CLI 설정도 없으면 기존 설치·연결 안내를 따릅니다. CLI 모드는 Serve에서 `127.0.0.1`의 전용 TCP 포트로 전달하며, 기존 매핑과 구별해 사용자가 확인한 포트만 추가합니다. Funnel은 지원하지 않습니다. 이 경로는 macOS Standalone 1.106.4의 CLI를 대상으로 하며, App Store 등 다른 배포판에서는 확인하지 않았습니다.

같은 Mac의 다른 프로그램도 이 백엔드에 연결할 수 있습니다. 게이트웨이는 전달 헤더를 신원으로 쓰지 않으므로, 페어링 비밀이나 이 경로에서 발급한 기기 자격 증명 없이는 보호된 기능을 쓸 수 없습니다. 소유자 자동 인증도 적용되지 않습니다. 재시작할 때는 저장된 백엔드 포트만 사용합니다. 시작할 때 해당 포트가 점유되어 있으면 최대 90초 동안 같은 포트를 다시 열어 봅니다. 포트를 열 때까지 CLI 수신은 비활성화되지만 Serve 매핑은 남습니다.

**다른 로컬 사용자가 없는 Mac에서만 이 TCP 경로를 사용하세요.** 게이트웨이가 중지되거나 비정상 종료됐을 때, 재부팅 뒤 아직 시작하지 않았을 때, 또는 포트를 열지 못했을 때 다른 로컬 프로그램이 포트를 차지하면 Serve가 그 프로그램에 브라우저의 세션 쿠키를 전달할 수 있습니다. 여러 사용자가 쓰는 Mac에서는 이 경로의 웹 대신 요청에 서명하는 beardr 앱을 권장합니다. 쿠키 유출이 의심되면 먼저 Serve 경로를 끄고 아래 기기 관리 절차에 따라 해당 기기를 해지하세요.

게이트웨이를 중지하거나 재시작하기 전에 `tailscale serve status`로 beardr의 **HTTPS 포트**와 대상을 확인하고, 그 포트에만 `tailscale serve --https=<포트> off`를 실행하세요. 점유 오류가 있으면 공개 주소에는 접속하지 말고 `beardr-gateway status`로 확인하세요. 저장된 백엔드 포트를 바꾸거나 경로를 폐기하려면 매핑을 끈 뒤 게이트웨이를 중지하고 `beardr-gateway serve-cli disable`을 실행하세요. 이 명령은 저장된 리스너 설정만 지우고 다른 매핑이나 기기 등록은 건드리지 않습니다. 다시 사용하려면 Phone setup을 실행하세요.

**기기 관리:** 호스트에서 `beardr-gateway devices list`로 기기를 확인하고 `beardr-gateway devices revoke <기기 ID>`로 해지할 수 있습니다. 페어링된 기기에 `beardr-gateway devices promote <기기 ID>`로 관리자 표시를 붙이면 그 기기의 웹 **설정 → 페어링된 기기**에서도 목록을 보고 해지할 수 있습니다. Tailscale 소유자 자동 인증만으로는 이 메뉴를 쓸 수 없습니다.

**업데이트 안내:** 기존 설치에서도 Tailscale 소유자 자동 인증을 자동으로 유지하지 않습니다. 새 버전으로 게이트웨이를 시작하면 이전에 자동 인증만 사용하던 기기는 QR 또는 코드로 페어링해야 합니다. 기존 페어링은 유지됩니다. Unix 모드에서 예전 동작이 꼭 필요하다면 호스트 터미널에서 `beardr-gateway owner-auth enable`을 실행하고 위험을 읽은 뒤 `yes`를 입력하세요. 자동 인증이 허용되는 기기에서는 브라우저 외의 앱도 페어링 없이 셸에 접근할 수 있습니다. `beardr-gateway owner-auth status`로 확인하고 `beardr-gateway owner-auth disable`로 끌 수 있습니다. 변경은 재시작 없이 반영되며, 끄면 자동 인증으로 열린 연결만 끊습니다.

### Phone setup을 여는 방법

herdr가 실행 중인 PC에서 다음 명령을 실행하면 **beardr: Phone setup**이 herdr 안에 열립니다. `beardr-gateway`를 `PATH`에 추가할 필요는 없습니다.

```sh
herdr plugin action invoke phone --plugin io.github.zerodice0.beardr
```

herdr를 시작할 때 활성 pane이 있고 게이트웨이의 연결 경로가 아직 확인되지 않으면 **beardr: Phone setup**이 한 번 자동으로 열립니다.

원한다면 [herdr의 플러그인 키 설정](https://herdr.dev/docs/plugins/#keybindings)에 따라 `~/.config/herdr/config.toml`에 다음 항목을 추가하고 설정을 다시 불러오세요. `prefix+ctrl+p`는 사용자 지정 키의 예시입니다.

```toml
[[keys.command]]
key = "prefix+ctrl+p"
type = "plugin_action"
command = "io.github.zerodice0.beardr.phone"
```

이 문서에서 `beardr-gateway`를 직접 실행하는 명령은 실행 파일이 `PATH`에 없다면 전체 경로를 사용하세요. 플러그인으로 설치했다면 `herdr plugin list --plugin io.github.zerodice0.beardr --json`이 표시하는 `plugin_root` 폴더에 `target/beardr-install/current/beardr-gateway`가 있습니다.

연결되지 않으면 PC 터미널에서 `beardr-gateway doctor`를 실행하세요. 실패한 점검마다 [오류 코드와 해결 방법](docs/error-codes.md)을 보여 줍니다. 연결 주소는 `beardr-gateway status`로 확인할 수 있습니다.

### 같은 LAN에서 앱으로 연결

게이트웨이는 같은 LAN에 있는 기기용 접속 경로를 제공합니다. Android 앱은 Android 10 이상에서 이 경로로 연결할 수 있으며, QR을 스캔하거나 주소, TLS 공개키 지문, 6자리 코드를 직접 입력해 페어링합니다. 브라우저는 이 주소를 사용할 수 없습니다.

PC의 herdr에서 **beardr: Phone setup**을 열고 `Same LAN (app only)`을 선택한 뒤 표시된 사설 IPv4 주소 중 하나를 고르세요. 호스트 터미널에서는 실행 중인 게이트웨이에 `beardr-gateway lan enable <사설 IPv4> [--port <포트>]`로 적용할 수 있습니다. 기본 포트는 `8443`이며 두 방식 모두 `yes`로 확인해야 합니다. 같은 LAN의 다른 기기도 포트에 접근할 수 있습니다. 여러 IP에서 접속해 연결 한도를 채우면 휴대전화가 새로 연결하거나 재접속하지 못할 수 있습니다. 방화벽이나 Wi-Fi 단말 간 연결 차단도 연결을 막을 수 있습니다.

게이트웨이를 다시 시작하면 저장된 사설 IPv4를 같은 인터페이스에서 사용하고, 넷마스크와 기본 게이트웨이의 IPv4·MAC 주소가 모두 같을 때만 기존 포트에서 LAN을 자동으로 다시 켭니다. 네트워크가 다르거나 확인할 수 없으면 꺼진 채로 두고, `lan status`, `doctor`, **Phone setup**의 LAN 화면에서 이유를 보여 줍니다.

`beardr-gateway lan disable`은 LAN 연결을 즉시 끊고 재시작 때 쓸 설정도 지웁니다. 실행 중 네트워크 변경을 감지해 LAN을 끈 경우에도 다시 `yes`로 확인해야 합니다. 링크나 주소가 그대로인 Wi-Fi 로밍은 감지하지 못할 수 있으므로, 다른 네트워크로 옮기기 전에 LAN을 직접 끄세요. macOS에서 LAN을 끈 직후 같은 포트를 열지 못하면 잠시 기다렸다가 다시 시도하세요.

PC의 herdr에서 **beardr: Phone setup**을 열고 `Same LAN (app only)`을 고르면 앱용 QR을 표시할 수 있습니다. QR을 스캔할 수 없다면 그 pane에 `code`를 입력해 주소, TLS 공개키 지문, 6자리 코드를 확인하세요.

### 원격 머신 공유

호스트에서 `beardr-gateway machines list`를 실행하면 herdr에 저장한 머신의 공유 상태, 공유 출처와 SSH 준비 조건을 확인할 수 있습니다. `beardr-gateway machines share <이름 또는 ID>`와 `beardr-gateway machines unshare <이름 또는 ID>`로 공유를 켜고 끄세요. 공유를 켜면 **페어링된 모든 기기가 해당 머신의 셸에 접근할 수 있습니다.** 이전 `BEARDR_ALLOWED_MACHINES`로 허용한 머신을 다시 승인해도 상태 파일에 공유를 추가하지 않습니다. 이 허용을 끄려면 이전 설정에서 ID를 빼세요. 공유한 SSH 대상이나 이름 있는 세션이 바뀌면 새 대상을 확인한 뒤 공유를 다시 켜야 합니다.

웹의 **설정 → 원격 머신**에서도 준비 조건을 점검하고 공유를 바꿀 수 있습니다. 공유를 바꾸려면 PC의 herdr에서 **beardr: Phone setup**을 열고, 표시된 QR로 해당 브라우저를 페어링한 뒤, 호스트에서 `beardr-gateway devices list`로 ID를 찾아 `beardr-gateway devices promote <기기 ID>`를 실행하세요. `demote`는 관리자 표시만 뗍니다. 이 표시는 실수로 설정을 바꾸지 않도록 하는 장치이며 셸 접근을 제한하지 않습니다. [자세한 준비 조건과 이전 설정을 옮기는 방법](docs/gateway-protocol.md#저장-머신-공유)도 확인하세요.

연결된 pane에 PNG, JPEG, GIF, WebP 이미지(최대 32 MiB)와 MP4, MOV, WebM 영상(최대 200 MiB)을 첨부하거나 붙여넣을 수 있습니다. 영상은 파일 앞부분의 형식 표지로 확인하며 변환하지 않습니다. 허용된 SSH 머신에서는 원격 pane의 작업 폴더 아래 `.beardr/`에 저장하며, 그곳에 안전하게 저장할 수 없으면 경로를 입력하지 않습니다. 원격 머신의 비대화형 SSH 세션에서 `python3`를 실행할 수 있어야 합니다.

포크를 직접 수정해 시험하려면 로컬에서 포크를 빌드한 뒤 `frontend/package.json`의 `@zerodice0/ghostty-web` 버전을 `file:<포크 경로>`로 잠시 바꾸고 `npm install --ignore-scripts`를 실행합니다.

## 웹 알림

HTTPS로 게이트웨이에 연결한 뒤 **설정 → 알림 → 알림 켜기**를 누르고 브라우저에서 권한을 허용하세요. 구독을 등록하면 시험 알림을 보냅니다. Android Chrome에서는 앱을 설치하지 않아도 알림을 받을 수 있습니다. iOS에서는 16.4 이상에서 beardr를 홈 화면에 추가한 뒤, 홈 화면에서 실행한 웹 앱의 설정에서 알림을 켜야 합니다. 알림에는 pane 이름과 상태를 표시하며 터미널 출력은 보내지 않습니다.

pane이 입력을 기다리면 10초 뒤, 작업을 끝내면 60초 뒤 알립니다. 대기 중 어느 기기에서든 그 pane을 보고 있거나 다음 턴이 시작되면 이전 알림을 취소합니다. 입력을 기다리던 pane이 작업을 끝내면 입력 대기 알림 대신 작업 완료 알림을 예약합니다. 원격 머신에서는 5초마다 상태를 확인하므로 알림이 더 늦게 오거나 목록을 확인하는 사이에 끝난 상태 전이를 놓칠 수 있습니다. 알림을 누르면 탭을 열거나 기존 탭으로 이동해 해당 pane을 선택합니다.

게이트웨이는 브라우저 공급자의 푸시 서비스에 직접 HTTPS로 연결합니다. 등록할 수 있는 푸시 주소는 Google, Mozilla, Apple, Microsoft의 알려진 도메인으로 제한합니다. 호스트에서 게이트웨이를 빌드하려면 OpenSSL 개발 헤더와 `pkg-config`가 필요합니다.

## OMP 인증과 모델 대체 알림

OMP 19.6.1에서 선택적으로 켤 수 있습니다. 같은 PC에서 실행 중인 beardr 게이트웨이와 웹 또는 Android 앱의 푸시 등록이 필요합니다. 게이트웨이와 같은 herdr 세션의 패널에서 아래처럼 실행하세요. `BEARDR_GATEWAY_BIN`에는 신뢰하는 실행 파일의 절대 경로를 지정하세요.

```sh
export BEARDR_GATEWAY_BIN="/설치된/플러그인/target/beardr-install/current/beardr-gateway"
omp -e "/저장소/integrations/omp/beardr-alerts"
```

매번 사용하려면 `beardr-alerts` 폴더를 OMP의 사용자 확장 폴더(기본값 `~/.omp/agent/extensions/`)에 복사하고 OMP를 실행하는 환경에 `BEARDR_GATEWAY_BIN`을 설정하세요. 이때는 `-e`를 함께 쓰지 마세요. 게이트웨이에 별도 `BEARDR_STATE_DIR`을 지정했다면 OMP에서도 같은 값을 사용하세요.

- 제공자별로 인증 장애가 처음 확인되면 한 번, 복구되면 한 번 알립니다. 이미 정상인 상태에서는 복구 알림을 보내지 않습니다.
- 재시도나 서브에이전트 시작 때 다른 모델을 선택하면 처음에는 바로 알립니다. 같은 종류의 대체가 같은 모델 조합으로 반복되면 패널을 합쳐 30분마다 추가 건수만 알립니다. 같은 모델로 다시 시도하거나 사용자가 직접 모델을 지정한 경우는 제외합니다.
- 서브에이전트는 실행 기록에서 실제로 선택한 모델을 확인한 뒤에만 알립니다. OMP가 대체로 표시하지 않은 부모 모델 상속도 감지합니다. 확장이 의도적으로 경로를 바꿨거나 지정 모델을 하나로 식별할 수 없는 경우는 제외합니다.
- 패널을 보고 있거나 다음 작업을 시작해도 이 알림은 취소되지 않습니다. 집계 시점에 원래 터미널을 확인할 수 없으면 패널 이동 없이 알림만 보냅니다.
- 알림에는 제공자와 모델 이름이 표시될 수 있습니다. 계정, 토큰, 오류 원문, 프롬프트, 파일 경로는 보내지 않습니다. 게이트웨이가 중지된 동안에는 알림을 받을 수 없습니다.

## 탭과 패널 사용

- **새 탭:** 왼쪽 목록에서 원하는 워크스페이스 옆의 **＋**를 누르세요.
- **패널 분할:** 목록에서 기준이 될 패널(pane)을 길게 누르고 오른쪽이나 아래쪽을 선택하세요. PC의 herdr 화면이 나뉘고, 휴대전화에는 새 패널 하나가 열립니다. 새 패널의 시작 폴더는 beardr가 따로 지정하지 않고 herdr의 기본 동작에 맡깁니다.
- **이동:** 키 바의 **herdr**를 눌러 이전·다음 탭이나 이웃 패널로 이동하거나 에이전트를 선택하세요. 키 바를 직접 편집해 둔 경우에는 편집기에서 **herdr** 버튼을 추가할 수 있습니다.

물리 키보드로도 이 동작을 실행하려면 설정에서 herdr 단축키를 켜세요. 기본으로는 키를 터미널에 그대로 보냅니다. 단축키를 켜면 호스트의 herdr 설정에 따라 접두키를 누른 뒤 키 바에 표시된 명령을 고를 수 있습니다. `Esc`로 취소하거나, 접두키를 한 번 더 눌러 터미널에 그 키를 보낼 수 있습니다. 예를 들어 접두키가 `Ctrl+P`라면 pi에 `Ctrl+P`를 보낼 때 두 번 누르세요.

게이트웨이는 시작할 때 환경 변수를 보고 herdr 설정 파일을 찾습니다. 표시된 접두키가 실제 키와 다르면 herdr와 게이트웨이가 같은 파일을 읽는지 확인하세요. 두 프로세스의 `HERDR_CONFIG_PATH`, `XDG_CONFIG_HOME`, `HOME` 값에 따라 [설정 경로](docs/gateway-protocol.md)가 달라질 수 있습니다.

브라우저가 키 조합을 먼저 처리하거나 공유한 SSH 머신의 키 설정을 읽을 수 없을 때는 키 바의 **herdr** 버튼을 사용하세요.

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

원격 머신 공유는 위 빌드 후 `npm --prefix frontend run test:machines:ssh`로 따로 시험합니다. 호스트의 일반 사용자로 실행하며, 사용자·PID·마운트 네임스페이스와 `/usr/share/empty.sshd`를 제공하는 Linux OpenSSH, `ssh-keygen`, util-linux의 `unshare`와 `script`가 필요합니다. 이 시험은 127.0.0.1에 임시 sshd만 띄우고, 임시 키와 격리된 이름 있는 herdr 세션을 사용합니다. 성공·실패한 준비 점검과 공유를 끈 뒤의 연결 종료를 확인합니다. 일반 `cargo test`에서는 실행하지 않습니다. 로그는 `spike/output/machines-ssh/`에 저장합니다.

`frontend/fixtures/herdr-0.9.5.json`에는 격리된 herdr 세션의 `terminal attach` 출력과 `pane read` 참조값이 들어 있습니다. 브라우저 시험은 재생한 화면의 텍스트, 박스 문자, 트루컬러 및 한글·이모지의 셀 폭을 이 참조값과 비교합니다. 녹화를 갱신하려면 Linux에서 herdr 0.9.5를 PATH에 둔 뒤 저장소 루트에서 다음 명령을 실행합니다. 사용자 기본 세션에는 붙지 않습니다.

```sh
python3 frontend/scripts/record-fixture.py frontend/fixtures/herdr-0.9.5.json
```
