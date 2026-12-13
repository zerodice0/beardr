# 연결 오류 코드

`beardr-gateway doctor`는 항목마다 `항목: ok`, `항목: 코드: 해결 방법` 또는 `항목: warning: 코드: 해결 방법`을 출력합니다. 경고는 종료 코드에 영향을 주지 않습니다. 연결 마법사에서도 같은 문제에 같은 코드를 씁니다. 코드 이름은 사용자에게 보여 주는 안내 문구와 별개로 유지합니다.

| 코드 | 뜻과 해결 방법 |
| --- | --- |
| `herdr_version_unsupported` | herdr 버전을 읽을 수 없거나 지원하는 버전이 아닙니다. herdr 0.9.x를 설치하고 실행 파일 경로를 확인하세요. |
| `plugin_config_invalid` | 플러그인 설정 또는 그 경로가 유효하지 않습니다. 설정 디렉터리의 소유권과 `env` 내용 및 파일 모드 `0600`을 확인하세요. |
| `plugin_state_invalid` | 게이트웨이 상태 디렉터리가 없거나 권한이 올바르지 않습니다. 현재 사용자 소유인 보호된 경로를 사용하고, 전용 디렉터리의 모드가 `0700`인지 확인하세요. |
| `gateway_not_running` | 게이트웨이가 실행 중인지 확인할 수 없습니다. herdr 플러그인 또는 `beardr-gateway start`로 실행하세요. |
| `gateway_fingerprint_mismatch` | 실행 중인 게이트웨이에 다른 빌드가 쓰였거나 지문을 확인할 수 없습니다. herdr에서 **beardr: Stop gateway**를 실행하고 중지된 뒤 **beardr: Start gateway**를 실행하세요. 소스 체크아웃에서 직접 실행했다면 현재 실행 파일로 `stop`을 실행한 뒤 `start`를 실행하세요. |
| `owner_auth_storage_unavailable` | 소유자 자동 인증 설정이나 이전 자동 인증 기기의 푸시 구독 정리를 저장하지 못했습니다. 켜기 요청은 실행 중인 정책에 반영하지 않습니다. 끄기 요청은 실행 중인 정책에 반영하지만 재시작하면 예전 설정으로 돌아갈 수 있습니다. 상태 디렉터리 권한과 여유 공간을 확인하고 재시작 전에 `owner-auth disable`을 다시 실행하세요. |
| `owner_required` | 웹 기기 목록 및 해지 권한이 없습니다. 호스트에서 `beardr-gateway devices promote <기기 ID>`로 관리자 표시를 붙이거나 `devices list`·`devices revoke <기기 ID>`를 사용하세요. |
| `proxy_settings_invalid` | 비공개 상태 디렉터리의 권한과 설정을 확인한 뒤 `beardr-gateway proxy enable`로 다시 설정하세요. |
| `proxy_listener_unavailable` | `beardr-gateway proxy status`와 `gateway.log`에서 업스트림 소켓이나 포트를 열지 못한 원인을 확인하세요. |
| `proxy_https_probe_failed` | 공개 DNS와 HTTPS 인증서를 확인하세요. 프록시의 업스트림, 실행 UID, 상위 디렉터리 탐색 권한과 `Host`·쿼리 전달을 확인하세요. |
| `lan_address_unavailable` | 호스트에서 사용할 수 있는 사설 IPv4 주소가 없거나 리스너가 해당 주소를 더는 사용할 수 없습니다. 휴대전화와 같은 LAN에 연결한 뒤 PC의 herdr에서 **beardr: Phone setup**에 표시된 주소를 선택하세요. |
| `lan_network_unavailable` | 호스트의 네트워크 인터페이스 또는 IPv4 기본 경로를 읽거나 감시할 수 없습니다. 호스트의 네트워크 상태를 확인한 뒤 LAN을 다시 켜세요. |
| `lan_listener_unavailable` | 실행 중인 게이트웨이에서 LAN 리스너를 확인할 수 없습니다. `beardr-gateway lan status`를 실행하고 LAN을 지원하는 게이트웨이 버전인지 확인하세요. |
| `lan_tls_probe_failed` | 호스트에서 리스너에 접속하지 못했거나 TLS 공개키 지문이 맞지 않습니다. `lan status`에서 주소, 포트, 지문을 확인하세요. 호스트에서 접속되더라도 방화벽이나 Wi-Fi 단말 간 연결 차단 때문에 휴대전화에서 연결되지 않을 수 있습니다. |
| `frontend_build_missing` | 프런트엔드 빌드를 찾을 수 없습니다. 플러그인 디렉터리에서 `./scripts/install-plugin.sh`를 다시 실행하거나 플러그인을 재설치하세요. 소스 체크아웃에서 직접 게이트웨이를 실행한다면 `frontend/`에서 `npm ci`와 `npm run build`를 실행하세요. |
| `machine_policy_invalid` | 원격 머신 공유 정책이 유효하지 않습니다. `machines.json`(`0600`), `BEARDR_ALLOWED_MACHINES`와 실행 중인 게이트웨이 상태를 확인하세요. |
| `machine_herdr_unsupported` | 원격 herdr 버전이 0.9.5가 아니거나 프로토콜이 맞지 않습니다. 원격에 herdr 0.9.5를 설치하고 서버를 다시 시작하세요. |
| `machine_named_session_required` | 저장 프로필의 named session이 실행 중이 아니거나 기본 세션입니다. 원격에서 named session을 시작하고 프로필에서 선택하세요. |
| `machine_streamlocal_unavailable` | 원격 Unix 소켓 전달이 거부됐습니다. sshd의 `AllowStreamLocalForwarding`, 키 제한과 herdr 소켓을 확인하세요. |
| `machine_profile_disabled` | 비활성 프로필은 공유할 수 없습니다. herdr에서 프로필을 활성화하세요. |
| `machine_name_ambiguous` | 같은 이름의 프로필이 여럿입니다. 프로필 ID를 쓰세요. |
| `machine_catalog_unavailable` | `herdr machine list --json`을 읽지 못했습니다. 호스트의 herdr를 확인하세요. |
| `machine_shared_by_env` | `BEARDR_ALLOWED_MACHINES`로 공유한 머신입니다. 그 설정에서 ID를 빼세요. 상태 파일에도 별도로 저장한 공유가 있으면 그 뒤에 공유 끄기를 실행하세요. |
| `machine_check_busy` | 다른 준비 점검이 실행 중입니다. 끝난 뒤 다시 시도하세요. |
| `machine_check_timeout` | 준비 점검이 제한 시간 안에 끝나지 않았습니다. SSH 연결을 확인하세요. |
| `machine_policy_changed` | 점검하는 동안 공유 설정이 바뀌었습니다. 현재 상태를 확인하고 다시 시도하세요. |
| `machine_admin_required` | 공유 변경은 호스트에서 관리자 표시를 붙인 기기만 할 수 있습니다. `beardr-gateway devices promote <기기 ID>`를 실행하세요. |
| `machine_target_changed` | SSH 대상 또는 이름 있는 세션이 승인된 값과 다릅니다. 현재 대상과 세션을 확인하고 공유를 다시 켜세요. |
| `machine_share_confirmation_required` | 공유를 켜기 전 확인이 필요합니다. 경고를 확인하고 다시 켜세요. |
| `tailscale_not_installed` | LocalAPI 소켓과 사용할 Tailscale 실행 파일을 찾지 못했습니다. Tailscale을 설치하고 `tailscaled`를 시작하세요. |
| `tailscale_localapi_unavailable` | Tailscale LocalAPI에 연결하거나 상태를 읽을 수 없습니다. 데몬을 시작하고 LocalAPI 소켓 경로와 권한을 확인하세요. |
| `tailscale_cli_unavailable` | macOS CLI 모드에서 상태 또는 Serve 매핑을 읽을 수 없습니다. 화면에 표시된 `tailscale` CLI에서 `status --json`과 `serve status --json`이 성공하는지 확인하세요. |
| `tailscale_logged_out` | Tailscale이 연결된 상태가 아닙니다. `tailscale up`을 실행하고 로그인을 마치세요. |
| `tailscale_https_unavailable` | 이 노드에 쓸 수 있는 인증서 이름이 없습니다. Tailscale 관리 콘솔에서 MagicDNS와 HTTPS 인증서를 켜세요. |
| `tailscale_serve_unreadable` | Serve 설정 또는 ETag를 읽을 수 없습니다. LocalAPI 접근 권한과 기존 Serve 설정을 확인하세요. |
| `tailscale_serve_permission` | Unix LocalAPI 모드에서 현재 사용자로 Serve를 변경할 수 없습니다. 기존 경로가 HTTPS 확인에 통과하면 경고만 표시합니다. 새 경로가 필요하면 관리자에게 Unix 소켓을 대상으로 Serve를 설정할 권한을 요청하세요. |
| `tailscale_serve_port_unavailable` | 지정 포트나 기본 후보가 이미 사용 중입니다. 기존 Serve 설정을 확인하거나 `BEARDR_HTTPS_PORT`에 빈 포트를 지정하세요. |
| `tailscale_funnel_enabled` | 이 게이트웨이를 Funnel로 공개하는 설정이 있습니다. Funnel을 끄고 Tailscale 네트워크 내부에서만 접근할 수 있는 Serve를 사용하세요. |
| `tailscale_serve_not_configured` | 이 게이트웨이의 Unix 소켓 또는 CLI 루프백 TCP 포트를 가리키는 Serve 경로가 없습니다. PC의 herdr에서 **beardr: Phone setup**을 열어 경로를 설정하세요. |
| `tailscale_serve_changed` | 확인하는 동안 Serve 설정이 바뀌었습니다. 현재 설정을 다시 검토한 뒤 PC의 herdr에서 **beardr: Phone setup**을 다시 여세요. |
| `tailscale_serve_apply_failed` | Tailscale이 Serve 변경을 적용하지 못했습니다. CLI 모드에서는 tailnet에 Serve가 활성화되어 있는지 확인하세요. 공식 CLI가 활성화 링크를 안내하면 해당 절차를 먼저 마치세요. Serve 설정을 점검한 뒤 PC의 herdr에서 **beardr: Phone setup**을 다시 여세요. |
| `tailscale_https_probe_failed` | 이 노드의 IP로 보낸 HTTPS 요청이 실패했거나, 응답이 실행 중인 게이트웨이에서 왔는지 확인하지 못했습니다. 출력에 표시된 원인에 따라 Tailscale 연결·접근 규칙, 인증서 또는 Serve 대상을 확인하세요. Tailscale을 사용자 공간 네트워킹(userspace-networking) 모드로 실행하면 호스트가 자기 Tailscale IP에 접속하지 못할 수 있습니다. 처음 설정할 때는 인증서 발급을 기다린 뒤 다시 시도하세요. |

Serve 적용 뒤 HTTPS 확인만 실패했다면 QR이나 직접 입력 코드는 발급하지 않지만, Tailscale에 적용된 Serve 설정은 그대로 남습니다. 수정한 뒤 [PC의 herdr에서 **beardr: Phone setup**을 다시 열면](../README.md#phone-setup을-여는-방법) 기존 경로를 먼저 검사합니다. 추가한 리스너를 지우려면 `tailscale serve status`로 대상을 확인한 다음 해당 포트에만 `tailscale serve --https=<포트> off`를 실행하세요. 다른 리스너까지 지우는 `reset`은 실행하지 마세요.

CLI 모드는 macOS에서 기존 Unix LocalAPI 소켓이 없고 명시 소켓도 없을 때만 선택합니다. 명시한 소켓이나 기본 소켓에서 연결·인증 오류가 나면 소켓을 먼저 확인하세요. `status`에 `Serve CLI: disabled`와 `cannot bind 127.0.0.1:<포트>`가 표시되면 기존 TCP 연결이 아직 종료 중이거나 다른 프로세스가 포트를 사용 중일 수 있습니다. 시작할 때 포트가 점유되어 있으면 게이트웨이는 저장된 포트만 최대 90초 동안 다시 시도합니다. 다른 포트를 고르거나 Serve 매핑을 수정하지는 않습니다. `No trusted macOS Tailscale CLI was found`가 표시되면 앱 번들이나 PATH의 공식 CLI와 상위 디렉터리의 소유권·권한을 확인하세요. 게이트웨이가 꺼졌거나 포트를 열지 못한 동안 다른 로컬 프로그램이 그 포트를 차지하면 Serve가 웹 쿠키를 전달할 수 있으므로, 해당 HTTPS 주소에 접속하지 마세요.

다른 로컬 사용자가 없는 Mac에서만 이 TCP 경로를 사용하세요. 여러 사용자가 쓰는 Mac에서는 웹보다 요청에 서명하는 beardr 앱을 권장합니다. 중지나 재시작 전에 `tailscale serve status`로 대상을 확인하고 해당 HTTPS 포트에만 `tailscale serve --https=<포트> off`를 실행하세요. 쿠키 유출이 의심되면 경로를 끄고 `beardr-gateway devices revoke <기기 ID>`로 기기를 해지하세요. 저장된 포트를 바꾸려면 Serve 포트를 끈 뒤 게이트웨이를 중지하고 `beardr-gateway serve-cli disable`을 실행하세요. 이 명령은 저장된 리스너 설정만 지웁니다.

## pane과 탭 닫기

| HTTP 상태·코드 | 뜻과 해결 방법 |
| --- | --- |
| 400 `invalid_close_target` | 닫기 요청의 형식 또는 대상 ID가 올바르지 않습니다. 목록을 다시 읽고 대상을 선택하세요. |
| 404 `close_target_not_found` | pane이나 탭이 이미 사라졌습니다. 목록을 다시 읽으세요. |
| 409 `close_target_changed` | 확인한 뒤 닫힐 대상이 바뀌었습니다. 목록을 다시 읽고 닫을 대상을 확인하세요. |
| 409 `close_requires_herdr` | 요청한 범위 밖의 worktree까지 닫힐 수 있어 멈췄습니다. PC의 herdr에서 대상을 직접 확인하세요. |
| 409 `close_confirmation_required` | herdr에서 별도로 확인해야 합니다. PC의 herdr에서 대상을 직접 확인하세요. |
| 502 `close_snapshot_failed` | herdr 목록을 읽지 못해 닫기 요청을 보내지 않았습니다. |
| 502 `herdr_close_failed` | herdr에서 닫기가 완료됐는지 확인하지 못했습니다. 목록을 다시 읽고 상태를 확인하세요. |
| 400 `invalid_search` | 검색어가 비어 있거나 200자를 넘거나 제어 문자를 포함합니다. 검색어를 고쳐 다시 시도하세요. |
| 404 `search_pane_not_found` | 검색할 pane이 이미 사라졌거나, 읽는 도중 pane ID나 머신 연결이 다른 대상으로 바뀌었습니다. 목록을 다시 읽으세요. |
| 502 `search_failed` | herdr에서 출력을 읽지 못했습니다. 잠시 뒤 다시 시도하세요. |

## 웹 페어링

| HTTP 상태·코드 | 뜻과 해결 방법 |
| --- | --- |
| `403 pairing_not_open` | 이 주소에서 직접 입력 코드가 발급되지 않았거나 만료됐습니다. 호스트에서 새 QR이나 직접 입력 코드를 발급한 뒤 다시 시도하세요. |
| `408 request_body_timeout` | 게이트웨이가 요청 본문을 2초 내에 받지 못했습니다. 연결 상태를 확인하고 다시 시도하세요. 이 제한은 웹 페어링뿐 아니라 머신 공유 설정, 웹 푸시 구독·해지 요청에도 적용됩니다. |

## Android 푸시 등록 (게이트웨이)

앱 서명 검증이 성공한 뒤의 응답이다. 일반 서명·인증 오류의 형식은 [앱 인증 프로필](app-auth.ko.md#7-오류와-진단)을 따른다. Worker의 오류는 별도의 [중계 오류 표](push-relay.md#오류)를 참고한다.

| HTTP | 코드 | 처리 |
| --- | --- | --- |
| `400` | `invalid_app_request` | 요청 필드와 인코딩을 확인한다. 본문에는 `registration_id`, `send_token`, `p256dh`, `auth`만 보낸다. |
| `409` | `push_registration_conflict` | 중복 사용 중이거나 삭제 대기 중인 등록 또는 발신 권한이다. 다른 기기의 등록을 덮어쓰지 않는다. |
| `503` | `push_relay_unavailable` | 이 게이트웨이는 유효한 앱 푸시 중계 주소 없이 빌드되었다. 페어링은 유지할 수 있지만 앱 푸시를 켤 수 없다. |
| `503` | `push_registration_unavailable` | 보호된 로컬 상태를 읽거나 기록할 수 없다. 상태 디렉터리와 `app-push.json`의 소유자 및 권한을 확인한다. |

## Android 앱

Android는 성공한 단계를 `dns_ok`, `tcp_ok`, `tls_ok`, `auth_ok`, `version_ok`, `herdr_ok`로 기록합니다. 알려지지 않은 응답은 본문을 공유하지 않고 HTTP 상태만 남깁니다. `herdr_unavailable`은 herdr 세션에 연결할 수 없다는 뜻이며, 위의 `herdr_version_unsupported`와 다릅니다.

| 코드 | 뜻과 해결 방법 |
| --- | --- |
| `address_invalid` | 호스트 추가 링크의 HTTPS 주소가 잘못되었습니다. PC의 herdr에서 **beardr: Phone setup**에 표시된 주소와 비교하세요. |
| `pairing_input_invalid` | 지원하지 않는 QR이거나 카메라를 사용할 수 없습니다. 새 QR 또는 직접 입력 코드를 사용하세요. |
| `pairing_qr_legacy` | 웹 QR에 구형 6자리 코드가 들어 있습니다. 게이트웨이를 업데이트한 뒤 새 QR을 발급하세요. |
| `lan_android_version_unsupported` | LAN에는 TLS 1.3을 지원하는 Android 10 이상이 필요합니다. Tailscale이나 사용자 도메인 경로를 쓰세요. |
| `lan_tls_failed` | LAN의 TLS 1.3 연결을 열지 못했습니다. PC의 herdr에서 **beardr: Phone setup**에 표시된 주소와 게이트웨이 상태를 확인하세요. |
| `lan_connection_failed` | LAN 연결이 끊겼거나 열리지 않았습니다. 게이트웨이를 다시 시작해도 같은 네트워크로 확인되면 LAN이 자동으로 다시 켜집니다. 연결되지 않으면 기기와 호스트가 같은 네트워크에 있는지 확인하고, PC의 herdr에서 **beardr: Phone setup**을 열어 LAN 상태를 확인하세요. |
| `dns_failed`, `tcp_failed`, `tls_failed` | 각각 주소 해석, 접속, 인증서 확인에 실패했습니다. 주소와 네트워크, 방화벽, 인증서와 기기 시간을 차례로 확인하세요. |
| `gateway_version_unsupported` | 앱이 기대하는 게이트웨이 응답 형식과 다릅니다. 앱과 게이트웨이 버전을 확인하세요. |
| `gateway_request_failed`, `connection_failed` | HTTP 교환이 중단되었거나 예상하지 못한 연결 오류가 발생했습니다. 호스트 상태를 확인한 뒤 다시 시도하세요. |
| `gateway_http_error` | 게이트웨이에서 리디렉션이나 예상하지 못한 HTTP 오류를 보냈습니다. 최종 HTTPS 주소와 게이트웨이 실행 상태를 확인하세요. |
| `invalid_code`, `invalid_qr_secret` | 각각 직접 입력 코드 또는 QR 비밀이 만료되었거나 유효하지 않습니다. 호스트에서 해당 자격을 다시 발급하세요. |
| `invalid_pairing_credential` | 게이트웨이가 페어링 요청 형식을 거부했습니다. 호스트와 앱을 업데이트한 뒤 새 자격을 받아 다시 시도하세요. |
| `unauthenticated`, `invalid_origin` | 인증이 없거나 요청 출처가 허용되지 않았습니다. 게이트웨이 주소와 페어링 상태를 확인하세요. |
| `rate_limited` | 직접 입력 코드의 시도 한도를 넘었습니다. 잠시 뒤 다시 시도하세요. |
| `identity_rate_limited` | 게이트웨이가 해당 원격 신원의 요청 속도를 제한했습니다. 잠시 뒤 다시 시도하세요. |
| `pairing_unavailable` | 게이트웨이가 페어링을 처리하지 못했습니다. 호스트의 상태 디렉터리와 권한을 확인하세요. |
| `app_auth_unsupported` | 이 게이트웨이에서 앱 인증 v1을 확인할 수 없습니다. 앱과 게이트웨이를 업데이트하세요. 쿠키로 대체하지 않습니다. |
| `device_key_unavailable` | 기기에서 서명 키를 만들거나 읽지 못했습니다. 기기 키 저장소를 확인한 뒤 새 QR이나 코드로 페어링하세요. |
| `invalid_app_request`, `invalid_device_key`, `app_body_digest_mismatch` | 앱 인증 요청의 형식, 공개키 또는 본문 다이제스트가 맞지 않습니다. 앱과 게이트웨이 버전을 확인하세요. |
| `app_nonce_invalid` | 일회용 요청 값이 만료됐거나 이미 소비됐습니다. 새 값을 받아 다시 서명하세요. 결과가 불명확한 변경 요청이나 터미널 입력은 자동으로 재전송하지 않습니다. |
| `app_clock_skew` | 서명 시각이 서버 UTC와 30초 넘게 차이 납니다. 앱은 유효한 TLS 응답의 `error.server_time`으로 해당 연결의 시각만 보정합니다. |
| `pairing_not_open` | 해당 주소에서 요청에 필요한 페어링 방법이 열려 있지 않습니다. 호스트에서 새 QR이나 직접 입력 코드를 발급하세요. |
| `app_rate_limited` | 앱 인증 요청, 일회용 값 또는 등록 수가 상한에 도달했습니다. `Retry-After` 이후에 다시 시도하세요. 등록 한도가 찼다면 쓰지 않는 기기를 해지하세요. |
| `app_auth_unavailable` | 게이트웨이 시계 또는 앱 기기 저장소를 사용할 수 없습니다. 호스트에서 UTC, 상태 디렉터리와 쓰기 권한을 확인하세요. |
| `request_body_timeout` | 게이트웨이가 제한 시간 안에 요청 본문을 받지 못했습니다. 네트워크와 프록시가 요청을 전달하는지 확인하세요. |
| `tls_pin_mismatch` | LAN TLS 지문이 저장한 값과 다릅니다. PC의 herdr에서 **beardr: Phone setup**을 열어 주소와 지문을 대조하세요. 호스트 키가 바뀌었다면 새 QR로 페어링하세요. |
| `pairing_cookie_missing` | 페어링 응답에 사용할 수 있는 기기 인증 쿠키가 없습니다. 호스트 설정을 확인하세요. |
| `credential_store_failed` | 기기 저장소에서 자격을 읽거나 쓰거나 삭제할 수 없습니다. 호스트를 다시 페어링하세요. |
| `herdr_unavailable` | 게이트웨이가 herdr 세션에 연결할 수 없습니다. 호스트에서 herdr가 실행 중인지 확인하세요. |
| `ws_connecting` | 터미널에 연결 중입니다. |
| `ws_ready`, `ws_observer` | 터미널 입력이 준비되었거나 다른 화면이 입력 권한을 사용 중입니다. |
| `ws_protocol`, `ws_gateway_error` | 메시지 형식이 맞지 않거나 게이트웨이가 연결을 종료했습니다. 호환 버전을 확인하고 다시 연결하세요. |
| `ws_ended`, `ws_closed` | 터미널 또는 WebSocket 연결이 끝났습니다. 필요하면 다시 연결하세요. |
| `ws_input_rejected`, `ws_input_timeout`, `ws_input_limit` | 입력을 처리하지 못했습니다. 앱은 이전 입력을 자동 재전송하지 않습니다. |
| `ws_send`, `ws_connect`, `tls_ws`, `auth_ws` | 각각 WebSocket 전송, 접속, 인증서 확인, 인증에 실패했습니다. 원인을 확인한 뒤 다시 연결하세요. |
| `native_link`, `native_init`, `native_render_error` | 터미널 렌더러를 불러오거나 실행할 수 없습니다. 지원 ABI인지 확인하고 진단을 공유하세요. |
| `native_started` | 앱이 네이티브 터미널을 초기화했습니다. |
| `crash_reporting_failed` | 앱이 크래시 보고 동의 변경을 적용하지 못했습니다. 앱을 다시 연 뒤 설정을 확인하세요. |
| `attach_busy` | 다른 클라이언트가 이 pane을 사용 중입니다. 앱은 입력권을 가져오지 않습니다. |
| `pane_not_found`, `unknown_host` | 게이트웨이에서 pane 또는 호스트를 찾지 못했습니다. 호스트에 다시 연결해 목록을 갱신하세요. |
| `machine_unavailable`, `machine_auth_required`, `machine_host_key_error` | 저장 머신에 연결할 수 없거나 SSH 인증·호스트 키 확인에 실패했습니다. 게이트웨이 관리자에게 확인을 요청하세요. |
| `machine_ssh_unsupported`, `machine_herdr_missing`, `machine_incompatible` | SSH 클라이언트 또는 저장 머신의 herdr 설치·버전·설정이 맞지 않습니다. |
| `machine_target_changed`, `machine_session_refused` | 저장 머신의 SSH 대상이 바뀌었거나 새 세션이 거부되었습니다. 게이트웨이에서 설정과 세션 한도를 확인하세요. |

터미널 연결이 `1008 unauthenticated`로 종료되면 해당 호스트에 다시 페어링하세요. 직접 입력 코드를 거부한 응답에 남은 시도 횟수가 포함되거나 시도 한도 응답에 `Retry-After` 초 값이 포함되면 앱에 함께 표시합니다.
