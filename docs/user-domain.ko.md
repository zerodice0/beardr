# 사용자 도메인으로 연결하기

사용자 도메인은 기본으로 꺼져 있습니다. 연결을 공개 인터넷에 열면 누구나 인증 엔드포인트에 접근할 수 있습니다. **TLS를 종료하는 프록시는 터미널 출력과 키 입력을 평문으로 읽거나 수정할 수 있습니다.** 신뢰하는 프록시에서만 이 경로를 켜세요.

[PC의 herdr에서 **beardr: Phone setup**을 열고](../README.md#phone-setup을-여는-방법) **Custom domain (advanced)**을 고르세요. 터미널에서 설정하려면 다음 명령을 실행하세요. `beardr-gateway`가 `PATH`에 없다면 [플러그인 폴더의 실행 파일 경로](../README.md#phone-setup을-여는-방법)를 사용하세요. 예시의 `example.com`, 소켓 경로와 프록시 계정은 실제 값으로 바꾸세요. 게이트웨이와 프록시는 같은 호스트에서 실행합니다.

```sh
beardr-gateway proxy enable https://example.com --proxy-user caddy
beardr-gateway proxy status
```

기본 업스트림은 Unix 소켓입니다. `--proxy-user`에는 프록시를 실행하는 계정 이름 또는 UID를 지정합니다. 생략하면 게이트웨이 UID로 실행한 프록시만 연결할 수 있습니다. `proxy status`에서 실제 소켓 경로를 확인하고, 프록시 계정이 소켓의 상위 디렉터리를 탐색할 수 있는지 확인하세요. 개인 홈의 권한을 열지 말고 필요하면 보호된 별도 상태 경로를 사용하세요. Phone setup은 게이트웨이 UID를 쓰므로, 프록시를 다른 계정에서 실행한다면 위 명령으로 먼저 설정하세요.

Unix 소켓을 쓸 수 없으면 `beardr-gateway proxy enable https://example.com --tcp 8080`으로 명시적으로 127.0.0.1에 TCP 업스트림을 열 수 있습니다. 이 경우 로컬 프로세스의 UID를 검사하지 않습니다. **게이트웨이가 꺼진 동안 다른 로컬 사용자가 포트를 먼저 열면 프록시가 그 프로세스에 세션 쿠키를 전달할 수 있습니다.** 다른 로컬 사용자가 없는 호스트에서만 TCP를 사용하고, 게이트웨이를 중지하거나 재시작하기 전에 프록시에서 공개 경로를 끄세요. 시작할 때 포트가 이미 사용 중이면 게이트웨이는 리스너를 열지 않고 오류를 기록합니다.

같은 업스트림에서 공개 주소나 UID를 변경하려면 먼저 `beardr-gateway proxy disable`을 실행하세요.

## Caddy

`reverse_proxy`는 WebSocket 업그레이드와 공개 `Host`를 기본으로 전달합니다. Caddy가 붙이는 `X-Forwarded-*`는 게이트웨이가 제거하므로 헤더 삭제 규칙을 추가하지 않아도 됩니다.

```caddyfile
https://example.com {
    reverse_proxy "unix//run/example-gateway-proxy/http.sock"
}
```

TCP 업스트림을 켰다면 `reverse_proxy "127.0.0.1:8080"`으로 바꾸세요.

## nginx

아래 설정은 `http` 블록 안에 넣습니다. 공개 `Host`를 포트까지 그대로 넘기려면 `proxy_set_header Host $http_host;`를 사용하세요. 앱 서명은 요청의 원래 경로와 쿼리를 검증하므로 `proxy_pass`에 `/`를 비롯한 URI를 붙이지 마세요. `client_max_body_size 200m;`은 게이트웨이의 영상 업로드 한도(200 MiB, 이미지는 32 MiB)에 맞춘 설정입니다. 영상을 한 번에 최대 15분 동안 올릴 수 있으므로 `proxy_request_buffering off;`로 본문을 디스크에 모으지 않고 그대로 전달하고, `proxy_read_timeout`과 `proxy_send_timeout`은 1800초 이상으로 두세요.

```nginx
map $http_upgrade $beardr_connection {
    default upgrade;
    '' close;
}
server {
    listen 443 ssl;
    server_name example.com;
    ssl_certificate /path/to/fullchain.pem;
    ssl_certificate_key /path/to/privkey.pem;
    location / {
        client_max_body_size 200m;
        proxy_request_buffering off;
        proxy_read_timeout 1800s;
        proxy_send_timeout 1800s;
        proxy_pass "http://unix:/run/example-gateway-proxy/http.sock";
        proxy_http_version 1.1;
        proxy_set_header Host $http_host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $beardr_connection;
    }
}
```

TCP 업스트림을 켰다면 `proxy_pass "http://127.0.0.1:8080";`으로 바꾸세요. 공개 주소에 별도 포트가 있으면 `listen`과 게이트웨이 설정에 그 포트를 지정하세요.

## Cloudflare Tunnel

Cloudflare가 공개 HTTPS를 종료하므로 **Cloudflare는 터미널 출력과 키 입력을 평문으로 볼 수 있습니다.** 이 운영 방식을 받아들일 수 있을 때만 사용하세요. `cloudflared`를 Unix 소켓에 붙일 때는 그 프로세스의 UID를 `--proxy-user`로 지정합니다. 아래는 기존 관리형 터널의 `ingress` 설정 예시입니다.

```yaml
ingress:
  - hostname: example.com
    service: unix:/run/example-gateway-proxy/http.sock
  - service: http_status:404
```

TCP 업스트림을 켰다면 `service: http://127.0.0.1:8080`으로 바꾸세요. WebSockets를 지원하는 경로를 사용하고 대시보드의 WebSockets 설정을 켜 둡니다. `httpHostHeader`로 `Host`를 덮어쓰거나 URL 재작성·원본 URL 정규화를 적용하지 마세요. Cloudflare 엣지의 경로·쿼리 보존은 이번에 종단 간으로 확인하지 않았습니다.

공개 호스트를 Cloudflare로 프록시하면 엣지에서도 요청 본문에 한도를 적용합니다. [Cloudflare의 HTTP 413 공식 문서](https://developers.cloudflare.com/support/troubleshooting/http-status-codes/4xx-client-error/error-413/)에 따르면 Free와 Pro는 100 MB, Business는 200 MB, Enterprise는 최대 5 GB까지 직접 설정할 수 있습니다. 영역의 `Maximum Upload Size` 설정으로 한도를 더 낮출 수도 있습니다. beardr의 영상 한도인 200 MiB(209,715,200바이트)는 Business의 200 MB보다 크므로, 200 MiB를 모두 쓰려면 그 크기를 허용하는 경로가 필요합니다.

## 연결 확인

프록시를 시작한 뒤 `beardr-gateway doctor`로 설정한 HTTPS 주소를 확인하세요. PC의 herdr에서 **beardr: Phone setup**을 열고 **Custom domain (advanced)**을 고르면 그 경로에 맞는 페어링 QR을 표시할 수 있습니다. 브라우저와 앱 모두 이 주소를 사용합니다. Serve에서 발급받은 쿠키나 앱 토큰은 Proxy에서 사용할 수 없습니다. 이 경로를 끄려면 호스트에서 `beardr-gateway proxy disable`을 실행하세요.

공개 경로에서는 직접 입력 코드보다 QR을 먼저 사용하세요. 코드가 열려 있는 동안에는 다른 사람의 실패한 시도도 같은 한도에 포함되므로 코드를 쓰지 못할 수 있습니다. QR에는 이 실패 한도를 적용하지 않습니다.

Unix와 TCP 업스트림 모두 HTTP 헤더 읽기를 5초, 동시 연결을 128개, 동시에 인증을 기다리는 WebSocket 업그레이드를 16개로 제한합니다. `/api/build`에는 인증 또는 일회용 경로 확인 키가 필요하지만, 페어링 화면을 띄우는 HTML과 프런트엔드 번들은 공개되므로 빌드 ID는 비밀이 아닙니다.
