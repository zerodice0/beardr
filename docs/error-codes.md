# 연결 오류 코드

`beardr-gateway doctor`는 항목마다 `항목: ok`, `항목: 코드: 해결 방법` 또는 `항목: warning: 코드: 해결 방법`을 출력합니다. 경고는 종료 코드에 영향을 주지 않습니다. 연결 마법사에서도 같은 문제에 같은 코드를 씁니다. 코드 이름은 사용자에게 보여 주는 안내 문구와 별개로 유지합니다.

| 코드 | 뜻과 해결 방법 |
| --- | --- |
| `herdr_version_unsupported` | herdr 버전을 읽을 수 없거나 지원하는 버전이 아닙니다. herdr 0.9.x를 설치하고 실행 파일 경로를 확인하세요. |
| `plugin_config_invalid` | 플러그인 설정 또는 그 경로가 유효하지 않습니다. 설정 디렉터리의 소유권과 `env` 내용 및 파일 모드 `0600`을 확인하세요. |
| `plugin_state_invalid` | 게이트웨이 상태 디렉터리가 없거나 권한이 올바르지 않습니다. 현재 사용자 소유인 보호된 경로를 사용하고, 전용 디렉터리의 모드가 `0700`인지 확인하세요. |
| `gateway_not_running` | 게이트웨이가 실행 중인지 확인할 수 없습니다. herdr 플러그인 또는 `beardr-gateway start`로 실행하세요. |
| `gateway_fingerprint_mismatch` | 실행 중인 게이트웨이에 다른 빌드가 쓰였거나 지문을 확인할 수 없습니다. herdr에서 **beardr: Stop gateway**를 실행하고 중지된 뒤 **beardr: Start gateway**를 실행하세요. 소스 체크아웃에서 직접 실행했다면 현재 실행 파일로 `stop`을 실행한 뒤 `start`를 실행하세요. |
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
| `tailscale_not_installed` | LocalAPI 소켓이 없고 PATH에 `tailscale`이나 `tailscaled` 실행 파일도 없습니다. Tailscale을 설치하고 `tailscaled`를 시작하세요. |
| `tailscale_localapi_unavailable` | Tailscale LocalAPI에 연결하거나 상태를 읽을 수 없습니다. 데몬을 시작하고 LocalAPI 소켓 경로와 권한을 확인하세요. |
| `tailscale_logged_out` | Tailscale이 연결된 상태가 아닙니다. `tailscale up`을 실행하고 로그인을 마치세요. |
| `tailscale_https_unavailable` | 이 노드에 쓸 수 있는 인증서 이름이 없습니다. Tailscale 관리 콘솔에서 MagicDNS와 HTTPS 인증서를 켜세요. |
| `tailscale_serve_unreadable` | Serve 설정 또는 ETag를 읽을 수 없습니다. LocalAPI 접근 권한과 기존 Serve 설정을 확인하세요. |
| `tailscale_serve_permission` | 현재 사용자로 Serve를 변경할 수 없습니다. 기존 경로가 HTTPS 확인에 통과하면 경고만 표시합니다. 새 경로가 필요하면 관리자에게 Unix 소켓을 대상으로 Serve를 설정할 권한을 요청하세요. |
| `tailscale_serve_port_unavailable` | 지정 포트나 기본 후보가 이미 사용 중입니다. 기존 Serve 설정을 확인하거나 `BEARDR_HTTPS_PORT`에 빈 포트를 지정하세요. |
| `tailscale_funnel_enabled` | 이 게이트웨이를 Funnel로 공개하는 설정이 있습니다. Funnel을 끄고 Tailscale 네트워크 내부에서만 접근할 수 있는 Serve를 사용하세요. |
| `tailscale_serve_not_configured` | 이 게이트웨이 소켓을 가리키는 Serve 경로가 없습니다. **beardr: Phone setup**에서 경로를 설정하세요. |
| `tailscale_serve_changed` | 확인하는 동안 Serve 설정이 바뀌었습니다. 현재 설정을 다시 검토한 뒤 **beardr: Phone setup**을 실행하세요. |
| `tailscale_serve_apply_failed` | Tailscale이 Serve 변경을 적용하지 못했습니다. Serve 설정을 점검한 뒤 **beardr: Phone setup**을 다시 실행하세요. |
| `tailscale_https_probe_failed` | 이 노드의 IP로 보낸 HTTPS 요청이 실패했거나, 응답이 실행 중인 게이트웨이에서 왔는지 확인하지 못했습니다. 출력에 표시된 원인에 따라 Tailscale 연결·접근 규칙, 인증서 또는 Serve 대상을 확인하세요. Tailscale을 사용자 공간 네트워킹(userspace-networking) 모드로 실행하면 호스트가 자기 Tailscale IP에 접속하지 못할 수 있습니다. 처음 설정할 때는 인증서 발급을 기다린 뒤 다시 시도하세요. |

Serve 적용 뒤 HTTPS 확인만 실패했다면 QR이나 직접 입력 코드는 발급하지 않지만, Tailscale에 적용된 Serve 설정은 그대로 남습니다. 수정한 뒤 **beardr: Phone setup**을 다시 열면 기존 경로를 먼저 검사합니다. 추가한 리스너를 지우려면 `tailscale serve status`로 대상을 확인한 다음 해당 포트에만 `tailscale serve --https=<포트> off`를 실행하세요. 다른 리스너까지 지우는 `reset`은 실행하지 마세요.
