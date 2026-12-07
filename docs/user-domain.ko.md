# 사용자 도메인으로 연결하기

사용자 도메인은 기본으로 꺼져 있습니다. 연결을 공개 인터넷에 열면 누구나 인증 엔드포인트에 접근할 수 있습니다. **TLS를 종료하는 프록시는 터미널 출력과 키 입력을 평문으로 읽거나 수정할 수 있습니다.** 신뢰하는 프록시에서만 이 경로를 켜세요.

호스트에서 **Phone setup → Custom domain (advanced)**을 열거나 다음 명령을 실행합니다. 예시의 `example.com`, 소켓 경로와 프록시 계정은 실제 값으로 바꾸세요. 게이트웨이와 프록시는 같은 호스트에서 실행합니다.

```sh
beardr-gateway proxy enable https://example.com --proxy-user caddy
beardr-gateway proxy status
```

기본 업스트림은 Unix 소켓입니다. `--proxy-user`에는 프록시를 실행하는 계정 이름 또는 UID를 지정합니다. 생략하면 게이트웨이 UID로 실행한 프록시만 연결할 수 있습니다. `proxy status`에서 실제 소켓 경로를 확인하고, 프록시 계정이 소켓의 상위 디렉터리를 탐색할 수 있는지 확인하세요. 개인 홈의 권한을 열지 말고 필요하면 보호된 별도 상태 경로를 사용하세요.

Unix 소켓을 쓸 수 없으면 `beardr-gateway proxy enable https://example.com --tcp 8080`으로 명시적으로 127.0.0.1에 TCP 업스트림을 열 수 있습니다. 이 경우 로컬 프로세스의 UID를 검사하지 않습니다. 같은 업스트림에서 공개 주소나 UID를 변경하려면 먼저 `beardr-gateway proxy disable`을 실행하세요.

## Caddy

`reverse_proxy`는 WebSocket 업그레이드와 공개 `Host`를 기본으로 전달합니다. Caddy가 붙이는 `X-Forwarded-*`는 게이트웨이가 제거하므로 헤더 삭제 규칙을 추가하지 않아도 됩니다.

```caddyfile
https://example.com {
    reverse_proxy "unix//run/example-gateway-proxy/http.sock"
}
```

TCP 업스트림을 켰다면 `reverse_proxy "127.0.0.1:8080"`으로 바꾸세요. 로컬 HTTPS 시험은 위의 동일한 `reverse_proxy`를 사용하고, 다른 곳에 노출되지 않도록 `bind 127.0.0.1`을 추가했으며, `tls <인증서> <개인 키>`로 임시 인증서를 지정했습니다.

## nginx

아래 설정은 `http` 블록 안에 넣습니다. 공개 `Host`를 포트까지 그대로 넘기려면 `proxy_set_header Host $http_host;`를 사용하세요. 앱 서명은 요청의 원래 경로와 쿼리를 검증하므로 `proxy_pass`에 `/`를 비롯한 URI를 붙이지 마세요.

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

## 연결 확인

프록시를 시작한 뒤 `beardr-gateway doctor`로 설정한 HTTPS 주소를 확인하고, `beardr-gateway phone --path proxy`로 그 경로에 맞는 페어링 QR을 만드세요. 브라우저와 앱 모두 이 주소를 사용합니다. Serve에서 발급받은 쿠키나 앱 토큰은 Proxy에서 사용할 수 없습니다. 이 경로를 끄려면 호스트에서 `beardr-gateway proxy disable`을 실행하세요.
