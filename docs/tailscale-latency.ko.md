# Tailscale로 beardr에 접속할 때 지연 줄이기

터미널을 열 때만 오래 걸리는지, 열린 뒤에도 키를 누를 때마다 늦는지 먼저 구분한다. 첫 화면에는 앱 인증, 패널 목록 조회, 화면 준비, 터미널 연결 시간이 모두 들어간다. `tailscale ping`은 이 가운데 네트워크 왕복 시간만 확인하는 도구다. Tailscale Serve를 사용해도 실제 데이터는 두 기기 사이를 직접 오갈 수 있다.

## 1. 설정을 바꾸기 전에 경로 확인

휴대전화에서 평소처럼 beardr로 해당 PC에 접속한 상태로 PC에서 실행한다. `PHONE`을 휴대전화의 Tailscale 기기 이름으로 바꾼다. macOS에서 `tailscale` 명령이 없고 Standalone 앱을 쓴다면 명령 앞의 `tailscale` 대신 `env TAILSCALE_BE_CLI=1 /Applications/Tailscale.app/Contents/MacOS/Tailscale`을 쓸 수 있다.

```sh
tailscale ping --until-direct=false --c=10 --timeout=2s PHONE
tailscale netcheck
```

- `via DERP(...)`로 시작해도 이후 `via IP:포트`로 바뀌면 직접 연결이다. `peer-relay`는 내 네트워크의 다른 기기를 경유한다. `tailscale status`에서도 활성 연결의 `direct`, `relay`, `peer-relay`를 확인할 수 있다.
- 휴대전화가 Wi-Fi를 쓸 때와 모바일 데이터를 쓸 때를 나눠 비교한다. 특정 망에서만 느리면 그 망부터 확인한다. 같은 망에서도 상대 PC에 따라 실제 경로가 다를 수 있다.
- `UDP: true`는 외부로 UDP를 보낼 수 있다는 뜻이다. `MappingVariesByDestIP: false`여도 모든 기기와 직접 연결된다는 보장은 없다. `PortMapping`이 비어 있는 것만으로 설정을 바꿀 필요는 없다.
- 출력에 공인 주소, 기기 이름, 사용자 정보가 포함될 수 있다. 결과를 공유할 때는 경로 종류와 지연 시간만 남긴다.

## 2. DERP가 계속될 때

1. 양쪽 네트워크에서 UDP 송신과 그 응답이 허용되는지 확인한다. 직접 연결이 안정적인 호스트는 그대로 둔다. 방화벽 전체를 끄거나 beardr HTTPS·SSH 포트를 인터넷에 공개할 필요는 없다.
2. 직접 관리하는 망에서만 Tailscale이 실제로 수신하는 UDP 포트를 확인하고, 필요한 경우 해당 기기의 해당 포트만 허용한다. 기본값은 UDP 41641이지만 실제 값은 다를 수 있다. 로컬 방화벽 허용과 공유기 포트 전달은 서로 다른 설정이다. 공유기에서 같은 외부 UDP 포트를 두 기기에 중복 전달하지 않는다. 통신사 NAT 뒤에서는 공유기만 바꿔도 해결되지 않을 수 있다. 이 작업을 위해 UPnP를 네트워크 전체에 켜는 것은 권하지 않는다.
3. 직접 연결이 어렵고 두 기기 모두와 빠르게 통신하는 다른 PC가 있다면, 그 PC를 Tailscale **Peer Relay**로 시험할 수 있다. 이 방식도 중계이므로 결과는 반드시 실제 지연으로 비교한다.

## 3. 선택 사항: 가까운 PC를 Peer Relay로 사용

세 기기 모두 Tailscale 1.86 이상이어야 한다. 중계 PC는 계속 켜져 있어야 하며 양쪽에서 도달 가능한 여유 UDP 포트가 필요하다. 통신량과 부하가 중계 PC에 추가된다. 기존 설정과 접근 정책을 먼저 기록한다. 아래는 중계가 꺼져 있고 UDP 40000이 비어 있는 Linux PC의 예다. `40000`은 예시이며 Tailscale 자체의 기본 포트 `41641`과 다르다.

```sh
sudo tailscale set --relay-server-port=40000
```

Tailscale 관리 콘솔 **Access controls → JSON editor**에서 기존 정책을 덮어쓰지 말고 `grants` 배열에 아래 객체를 추가한다. `src`에는 중계를 통해 접속하려는 고정 PC, `dst`에는 중계 PC의 실제 Tailscale IP를 넣는다. 아래 문자열은 자리표시자다. `src`를 `*`로 열지 않는다. 이 권한이 기존 기기 간 접속 권한을 대신하지는 않는다.

```json
{
  "src": ["TARGET_PC_TAILSCALE_IP"],
  "dst": ["RELAY_PC_TAILSCALE_IP"],
  "app": {"tailscale.com/cap/relay": []}
}
```

휴대전화에서 대상 PC에 다시 접속한다. 대상 PC에서 `tailscale status`와 위의 `tailscale ping`으로 `peer-relay` 사용 여부와 지연을 확인한다. 직접 연결이 되면 직접 경로가 우선이다. 중계가 선택되지 않거나 개선이 없으면 추가한 정책과 방화벽 예외만 제거하고 아래 명령으로 중계를 끈다. 기존에 다른 포트를 사용했다면 그 값으로 되돌린다.

```sh
sudo tailscale set --relay-server-port=""
```

공식 문서: [연결 방식](https://tailscale.com/docs/reference/connection-types) · [netcheck와 NAT](https://tailscale.com/docs/reference/device-connectivity) · [방화벽과 포트](https://tailscale.com/docs/reference/faq/firewall-ports) · [Peer Relay 설정](https://tailscale.com/docs/features/peer-relay)
