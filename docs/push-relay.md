# Android 푸시 중계 프로토콜 (v1)

앱은 FCM 등록 토큰을 Cloudflare Worker에 보낸다. Worker는 앱에 발신 토큰, 관리 토큰, 공개 등록 식별자를 발급한다. 앱은 인증된 페어링 경로로 발신 토큰을 게이트웨이에 넘긴다. 게이트웨이는 앱이 같은 경로에서 제공한 `p256dh`·`auth`로 메시지를 암호화한다. Worker는 암호문을 FCM 데이터 메시지로 전달한다.

## HTTP API

게이트웨이와 앱은 반드시 `BEARDR_PUSH_RELAY_ORIGIN`에 같은 Worker 오리진을 넣어 빌드해야 한다. 다르면 재등록이 반복되어 등록 한도를 소진한다. 오리진은 경로 없는 HTTPS 주소다. 기기가 보낸 주소나 리디렉션을 따르지 않는다. 권한 토큰은 각각 독립적으로 생성한 256비트 난수를 소문자 16진수 64자로 인코딩한 것이다. 인증에는 `Authorization: Bearer <token>`을 사용한다. 토큰을 URL, 로그, 오류 보고에 넣지 않는다. 본문이 필요한 요청에는 `Content-Type: application/json`과 표에 적힌 필드만 담은 UTF-8 JSON 객체를 보낸다. Worker는 본문을 8,192바이트로 제한하고 응답에 `Cache-Control: no-store`를 보낸다.

| 요청 | 인증 | JSON 본문 | 성공 응답 |
|---|---|---|---|
| `POST /v1/registrations` | 없음 | `{"fcm_token":"<FCM 등록 토큰>"}` | `201` `{"send_token":"…","manage_token":"…","registration_id":"…"}` |
| `PATCH /v1/registrations` | `manage_token` | `{"fcm_token":"<새 FCM 등록 토큰>"}` | `204`. 권한 토큰 두 개, 등록 식별자와 분당 발신 횟수를 유지한다. |
| `DELETE /v1/registrations` | `manage_token` 또는 `send_token` | 없음 | `204`. 등록을 지우고 두 권한을 해지한다. 형식이 맞는 토큰이면 이미 없더라도 같은 응답을 반환한다. |
| `POST /v1/send` | `send_token` | `{"ciphertext":"<base64url 암호문>"}` | `202` `{"status":"accepted"}`. FCM이 수락했으며, 기기가 수신했음을 뜻하지는 않는다. |

- `fcm_token`은 공백 없는 출력 가능 ASCII 1~512자로 받는다. FCM은 [Android `getToken()`](https://firebase.google.com/docs/cloud-messaging/android/first-message)의 길이 상한을 보장하지 않는다. [공개 사용 사례](https://stackoverflow.com/questions/39959417/what-is-the-maximum-length-of-an-fcm-registration-id-token)에는 152자와 163자가 보고되었다. 512자는 이보다 세 배 이상 여유를 둔 중계 자체 한도다. 앱을 연동할 때 실제 기기의 토큰 **길이만** 확인한다. Worker는 등록 시 FCM에 검증 요청을 보내지 않는다.
- `registration_id`는 Worker가 무작위로 생성한 128비트 값(소문자 16진수 32자)이다. 비밀이나 권한 토큰이 아니다. Worker는 권한 토큰으로 행을 고르고, 그 행의 `registration_id`를 FCM의 `message.data`에 넣는다. 게이트웨이가 이 값을 지정할 수 없다.
- `ciphertext`는 [RFC 8291](https://www.rfc-editor.org/rfc/rfc8291.html) `aes128gcm` 헤더와 암호문 전체를 패딩 없는 base64url로 인코딩한 값이다. 최대 4,000자(원본 최대 3,000바이트)를 받는다. FCM에는 `notification` 없이 `message.data.ciphertext`와 `message.data.registration_id`만 보내고 Android TTL을 `300s`, `android.priority`를 `high`로 지정한다. 앱이 복호화 직후 사용자에게 보이는 알림을 띄우므로, Doze에서도 제때 전달할 수 있도록 [FCM의 고우선순위 지침](https://firebase.google.com/docs/cloud-messaging/android/message-priority)을 따른다. FCM은 알림이 반복해서 표시되지 않으면 우선순위를 낮출 수 있다. 두 데이터 항목의 키와 값은 최대 `10 + 4000 + 15 + 32 = 4057`바이트로 [4,096바이트 한도](https://firebase.google.com/docs/cloud-messaging/error-codes) 이하다.
- 발신 토큰 하나당 UTC 분마다 10회까지 시도한다. D1에서 원자적으로 횟수를 늘린 뒤 FCM 토큰을 복호화하므로, 그 이후의 복호화·OAuth·FCM 실패도 슬롯을 사용한다. 형식 오류와 기본 FCM 설정 누락은 슬롯을 사용하지 않는다. 분 경계 직전과 직후에는 두 분의 허용량을 연달아 쓸 수 있다.

### 등록 제한과 만료

- UTC 날짜마다 기본값으로 IP 대역당 10건, ASN(자율 시스템 번호)당 50건, 중계 전체 1,000건까지 새 등록을 수락한다. `CF-Connecting-IP`의 IPv6는 /64, IPv4와 IPv4 매핑 IPv6(`::ffff:a.b.c.d`)는 IPv4 /32로 정규화한 뒤 날짜별 HMAC으로 바꿔 D1에 저장한다. 주소가 없거나 잘못되면 공통 대역 버킷을 쓴다. ASN은 [Cloudflare가 제공하는 `request.cf.asn`](https://developers.cloudflare.com/workers/runtime-apis/request/#incomingrequestcfproperties)만 사용한다. 값이 없거나 유효한 양의 32비트 정수가 아니면 공통 ASN 버킷에 같은 ASN 한도를 적용한다.
- ASN당 50건은 한 네트워크가 여러 IP 대역을 쓰더라도 전역 한도의 5%만 차지하도록 정한 초기값이다. 여러 사용자가 같은 통신사나 클라우드 ASN을 공유하면 정상 등록도 함께 제한될 수 있다. 세 한도와 등록 행·카운터 기록은 D1 트랜잭션 하나로 처리한다. 제한에 걸린 요청은 D1에 쓰지 않는다. [Workers Rate Limiting 바인딩](https://developers.cloudflare.com/workers/runtime-apis/bindings/rate-limit/) 문서에서 Free 플랜 지원을 확인하지 못했고, 바인딩 자체도 위치별 근사 제한이므로 D1을 사용한다. 전역 등록 상한이 소진돼도 기존 등록의 발신과 `PATCH`에는 이 제한을 적용하지 않는다.
- UTC 날짜 단위(`created_day`, `last_used_day`)로 기록한다. 제한 내 발신 시도와 `PATCH`는 `last_used_day`를 갱신한다. FCM이 한 번도 수락하지 않은 등록은 생성일에 3을 더한 UTC 날짜부터 만료된다(생성 시각에 따라 48~72시간). 페어링 직후 시험 푸시를 보낼 시간은 주면서, 시험하지 않은 등록을 오래 보관하지 않기 위한 기간이다. 해당 기간은 `PATCH`만으로 연장되지 않는다. 한 번이라도 FCM이 수락한 등록은 마지막 사용일부터 90일이 지나면 만료된다.
- 발신과 `PATCH`는 삭제 작업을 기다리지 않고 만료된 등록을 거부한다. 무료 Cron Trigger가 매시간 7분에 만료 등록과 전날까지의 카운터를 각 250개까지 삭제한다. 순서대로 처리하므로 한꺼번에 많은 등록이 만료되면 물리 삭제가 늦어질 수 있다. FCM이 수락한 뒤 최초 발신 기록에 실패하면 이미 수락한 메시지에 `202`를 반환하고 본문 없는 오류 로그만 남긴다. 그 등록은 최초 발신 날짜 판정이 갱신되지 않았을 수 있다.
- 등록마다 `validate_only`를 호출하지 않는다. 새 등록 1건마다 FCM 호출 1건, 공유 캐시에 재사용할 토큰이 없으면 OAuth 호출과 RSA 서명이 추가될 수 있다. 일일 상한까지라면 최소 FCM 호출 1,000건이 추가되고, 등록 경로에도 10ms 위험이 생긴다. 또한 검증 성공은 토큰 소유를 증명하지 못한다. 현재는 첫 발신의 명시적인 무효 응답에서 등록을 지운다.

### 오류

응답 본문은 `{"error":"<코드>"}`이고, D1 오류에만 `detail`이 추가된다.

| 상태 | 코드 | 처리 |
|---|---|---|
| `400` | `invalid_json`, `invalid_fcm_token`, `invalid_ciphertext` | 본문이나 인코딩을 고친다. |
| `401` | `invalid_token` | `WWW-Authenticate: Bearer`를 반환한다. 알려진 유효한 형식의 발신 토큰으로 요청했는데 이 JSON 응답이 오면, 해당 토큰으로 발신을 중단하고 앱 재등록을 기다린다. |
| `404` / `405` | `not_found` / `method_not_allowed` | 경로 또는 메서드를 고친다(`405`는 `Allow` 포함). |
| `409` | `registration_changed` | FCM 응답을 기다리는 동안 등록이 바뀌었다. 기존 토큰을 버리지 말고 상태를 확인한 뒤 필요한 경우 다시 시도한다. |
| `410` | `unregistered`, `invalid_registration` | FCM의 구조화된 `404 UNREGISTERED` 또는 토큰이 유효하지 않다고 **명시**한 구조화된 `400 INVALID_ARGUMENT`에 대해서만 등록을 지운다. 이 응답이면 게이트웨이는 발신 토큰을 버리고 앱은 새로 등록한다. |
| `413` / `415` | `too_large`, `ciphertext_too_large` / `unsupported_media_type` | 본문·암호문 크기 또는 `Content-Type`을 고친다. |
| `429` | `rate_limited`, `registration_limited` | `Retry-After`(초)까지 기다린다. 발신 제한은 다음 UTC 분, 등록 제한은 다음 UTC 날짜에 풀린다. |
| `500` | `fcm_configuration_error`, `internal_error` | FCM 설정 누락·자리표시, PKCS#8 오류, OAuth 영구 오류(예: `invalid_grant`), 저장 토큰 복호화 실패 등을 운영자가 확인한다. 자동으로 반복 재시도하거나 발신 토큰을 버리지 않는다. |
| `502` | `fcm_rejected` | FCM이 거부했다. 일반 `404`(HTML 포함), 토큰 오류로 판별할 수 없는 `INVALID_ARGUMENT` 등이 해당한다. 등록을 버리지 않고 먼저 설정과 메시지를 확인한다. |
| `503` | `storage_unavailable` | 공식 오류 문구가 일치하면 `detail: daily_quota` 또는 `storage_full`, 그 외에는 `other`다. `daily_quota`는 `Retry-After`만큼 기다리고, `storage_full`은 운영자가 정리한다. `other`는 잠재적인 일시 오류로 간주해 제한적으로 재시도한다. |
| `503` | `fcm_unavailable` | OAuth 일시 오류, FCM `401`·`429`·`5xx`, 타임아웃이나 네트워크 장애다. FCM `429`에는 올바른 `Retry-After`(초 또는 HTTP 날짜)를 전달한다. 이 헤더가 없으면 지수 백오프와 지터를 적용해 제한적으로 재시도한다. |

Cloudflare는 Worker가 실행되기 전에 오류를 내거나 CPU 초과로 실행을 끊을 수 있다. 게이트웨이는 `.error` 값이 있는 정해진 JSON 응답과 플랫폼의 HTML·비JSON 응답을 구분한다. 플랫폼 `1027`을 식별할 수 있으면 UTC 자정까지 발신을 중단한다. `1102` 또는 원인 불명의 비JSON 응답은 전달 여부를 알 수 없는 장애로 기록한다. `Retry-After`가 있으면 따르고, 없으면 제한적인 백오프를 적용한다. 게이트웨이는 발신과 삭제 정리에서 모두 `Retry-After`를 최대 86,400초(1일)로 제한한다. 중계의 가장 긴 할당량 주기가 다음 UTC 자정에 끝나므로 하루면 그 주기를 넘길 수 있고, 잘못된 헤더가 재시도를 기한 없이 막는 일도 방지한다. 게이트웨이 등록 조회의 `retry_at`은 이 발신 대기를 앱에 알리며, 같은 본문으로 다시 등록해도 대기는 해제되지 않는다. 플랫폼 오류만으로 권한을 삭제하지 않고 응답 원문도 로그에 넣지 않는다.

Worker는 푸시를 보관하거나 자동 재시도하지 않는다. 타임아웃 뒤에도 FCM이 받은 메시지가 도착할 수 있다. 같은 이벤트만 재시도할 때는 새 발신 시각과 nonce를 만들지 않고 같은 암호문을 보낸다. 유효 시간 내에 재시도할 수 없으면 해당 메시지는 버린다. 갱신·해지 전 이미 FCM 토큰을 조회한 발신과 FCM이 수락한 메시지는 취소할 수 없다.

## Android 진행 알림과 접속 경로

Android 16 이상에서 푸시를 켠 앱은 `GET /api/app/v1/push-registration` 응답에 `live_updates`가 있을 때만 등록 요청(`PUT`)에 이 필드를 포함한다. 기존 등록도 같은 등록 ID로 갱신할 수 있다. 이 필드를 지원하지 않는 게이트웨이나 이전 Android 버전에서는 기존 방식으로 입력 대기와 완료를 알린다.

진행 알림을 신청한 앱에는 게이트웨이가 pane별로 암호화한 메시지에 `state`와 `changed_us`(상태가 바뀐 시각, Unix 마이크로초)를 넣는다. `working`은 작업 시작과 경과 시간을 표시하며 진행률을 추정하지 않는다. `blocked`와 `done`은 같은 알림을 각각 입력 대기와 완료로 갱신한다. `cancel`은 알림을 조용히 닫는다. 앱은 늦게 도착한 과거 상태로 알림을 되살리지 않는다. 진행 알림을 눈에 띄게 표시할지는 Android 설정에 따라 달라진다.

같은 게이트웨이로 확인된 LAN과 Tailscale 프로필은 한쪽에서만 푸시를 받는다. 두 경로의 페어링 자격은 공유하지 않는다. 로컬 pane의 개별 입력 대기 알림에 붙는 요청 식별자와 만료 시각은 [pi 승인 연동](approval.ko.md)을 참고한다.

## 앱·게이트웨이 연동 완료 조건

1. 앱 설치 하나에서 **게이트웨이마다 활성 등록 하나**를 유지한다. 서로 같은 게이트웨이인지 확인되지 않은 호스트는 별도로 등록한다. FCM 토큰은 호스트 간에 같을 수 있지만, 중계 발신·관리 권한 및 Web Push 수신 키 쌍과 `auth` 비밀은 호스트마다 독립적으로 만든다. 앱은 `registration_id`를 로컬 호스트, 예상 `host_id`, 키 쌍 및 `auth`에 연결한다. `host_id`는 앱이 페어링 때 부여한 무작위 128비트 값(소문자 16진수 32자)이다. 같은 `host_id`를 페어링한 게이트웨이에 전달한다. FCM 토큰이 바뀌면 앱은 모든 활성 호스트를 `PATCH`로 갱신한다. 호스트 제거 시 해당 등록만 해지한다.
2. 현재 `crates/beardr-gateway/src/push.rs`의 `encrypted_message`는 구독 URL과 VAPID 서명을 사용하는 **완성된 Web Push HTTP 요청**을 반환한다. 그 `Payload`에는 `machine_id`가 있을 수 있지만 발신 시각이나 nonce는 없다. 연동 작업에서 RFC 8291 바이트열만 반환하는 Android 중계용 새 함수를 추가하고, 별도 평문 스키마에 기존 알림 필드와 `host_id`, `sent_at`(UTC Unix 초, 정수), `nonce`(메시지별 무작위 128비트, 소문자 16진수 32자)를 넣는다. 이 필드 역시 암호화와 인증의 대상이다. Web Push 동작은 그대로 둔다.
3. 앱은 FCM 데이터의 `registration_id`를 키 선택에만 쓰고, 모르는 식별자는 버린다. 고른 키로 복호화와 인증에 성공한 뒤에만 평문의 `host_id`가 예상값인지 확인한다. 실패하면 다른 키를 차례로 시도하거나 알림을 띄우지 않는다. 호스트마다 키와 `auth`를 다르게 쓰므로 한 게이트웨이가 다른 호스트 이름을 넣어도 그 호스트로 가장할 수 없다.
4. 앱은 인증된 `sent_at`이 수신 검사 시각 기준 `now − 330초`부터 `now + 30초`까지인 경우에만 받는다. TTL 300초에 시계 오차 30초를 허용한 범위다. 앱은 표시하기 전에 `(registration_id, nonce)`를 중복 검사와 함께 원자적으로 영속 저장하고, 최초 수락 뒤 10분 동안 보관한다. 따라서 재시작이나 동시 수신에도 중복 알림을 표시하지 않는다. 오래되거나 미래인 메시지·호스트 불일치·변조·재전송을 실제 앱에서 시험해야 연동이 완료된다.
5. 신규 푸시 등록에서 `429 registration_limited`를 받아도 앱은 페어링을 완료한다. 푸시 등록만 대기 상태로 저장하고, 사용자에게 푸시가 아직 활성화되지 않았음과 재시도 예정 시각을 표시한다. `Retry-After`가 지난 뒤 자동으로 다시 등록하고, 성공하면 같은 호스트에 발신 권한을 연결하고 활성 상태를 표시한다. 다시 `429`를 받으면 새 `Retry-After`를 따른다. 대기 중 호스트를 제거하면 재시도를 취소한다. 전역 등록 상한이 소진된 상태에서 신규 페어링은 완료되고 기존 등록의 발신·`PATCH`는 계속되는지 확인한다.
6. 게이트웨이는 암호화 전에 발신 토큰별로 대기 알림을 합친다. 같은 pane의 반복 상태는 최신 상태만 남기고, 여전히 유효한 여러 pane 알림이 한꺼번에 준비되면 요약 알림 한 건으로 묶는다. 사용자 입력이 필요한 상태를 완료 알림보다 우선한다. 재시도를 포함해 토큰당 UTC 분당 최대 10건만 보낸다. `429 rate_limited`가 오면 `Retry-After`까지 추가 발신을 멈추고 그때도 유효한 알림만 보낸다. 이미 보낸 이벤트를 재시도할 때는 같은 암호문을 사용한다. 한 분에 10건이 넘는 이벤트가 들어와도 한도를 지키면서 최신 상태를 전달하는지 확인한다.

게이트웨이 쪽 암호화 시험 자료는 [`frontend/tests/fixtures/push-relay-vectors.json`](../frontend/tests/fixtures/push-relay-vectors.json)에 둔다. 공개 시험용 수신 키만 사용하며, 키와 암호문은 패딩 없는 base64url이다. `private_key`는 32바이트 P-256 스칼라, `p256dh`는 65바이트 비압축 공개점이다. `now`를 수신 검사 시각으로 사용하고 각 `cases`의 `ciphertext`를 복호화한 뒤 `expected`로 판정한다. 변조 사례에는 인증된 `plaintext`가 없으므로 `null`이다. 요약 알림의 `machine_id`와 `pane_id`도 `null`이며, 특정 pane이 아니라 호스트를 가리킨다. 이 자료는 실제 Android 수신·재생 방지 시험을 대신하지 않는다.

## 운영 중 등록 한도 조정

1. 정상 사용자의 신규 등록이 거부된다는 신고가 있으면 Workers Logs에서 `event=registration_limited`를 찾아 UTC 날짜별로 `scope`(`prefix`, `asn`, `global`)를 집계한다. 여러 한도가 동시에 찼다면 `global`, `asn`, `prefix` 순으로 하나만 기록한다. 로그에는 IP, ASN 번호, 버킷 식별자를 남기지 않는다. 집계만으로 정상 요청과 남용을 구별할 수 없으므로, 앱의 등록 대기 신고와 대조하고 계정의 요청·D1 사용량도 확인한다.
2. 정상 트래픽에서도 반복되면 해당 `REGISTRATION_LIMIT_PREFIX`, `REGISTRATION_LIMIT_ASN` 또는 `REGISTRATION_LIMIT_GLOBAL`을 `relay/wrangler.jsonc`의 `vars`에서 필요한 만큼 올리고, 승인 후 재배포한다. 각 설정은 1~2,000 사이의 JSON 정수다. 빠졌거나 잘못된 값은 항목별 기본값(10·50·1,000)으로 되돌리고, Worker가 첫 이벤트를 처리할 때 `invalid_registration_limit` 경고에 한도 범주와 기본값만 기록한다. 전역 상한을 바꾸기 전에 아래 쓰기·정리 예산을 다시 계산하고, 배포 뒤 등록 거부와 사용량을 다시 확인한다. 남용이 늘면 이전 값으로 돌린다.
3. 한도를 올려도 정상 등록과 남용이 같은 버킷을 계속 소진하면 App Check 검증을 통과한 등록에 별도 버킷을 두는 방안을 검토한다. 검증된 앱을 위한 슬롯을 별도로 확보하되, 미검증 등록은 기존 상한을 유지하고 양쪽을 합한 전역 쓰기 상한도 둔다. 실제 앱 검증과 무료 예산을 확인한 뒤 별도 승인으로 도입한다. 현재 구현에는 App Check가 없다.

## 보안과 개인정보

- D1에는 용도를 분리한 발신·관리 토큰의 SHA-256 해시를 저장한다. FCM 등록 토큰은 AES-256-GCM으로 암호화해 `버전.IV.암호문`으로 보관한다. `beardr/fcm-token/v1:<키 버전>:<send_hash>`를 추가 인증 데이터(AAD)로 묶어 다른 등록 행의 암호문으로 바꾸면 복호화가 실패한다. 해지 또는 만료로 행을 지워도 D1 무료 플랜의 [Time Travel](https://developers.cloudflare.com/d1/reference/time-travel/)에는 이전 데이터가 최대 7일 남을 수 있다.
- Google OAuth 액세스 토큰은 AES-256-GCM으로 암호화해 D1에 설정별로 한 행씩 저장한다. 캐시된 토큰으로 할 수 있는 일은 서비스 계정 키로 할 수 있는 일을 넘지 않으므로 새 비밀을 두지 않고 서비스 계정의 PKCS#8 키에서 HKDF-SHA-256으로 암호화 키와 HMAC 지문 키를 따로 유도한다. 두 키는 `beardr/fcm-oauth-cache/v2` 아래에서 서로 다른 용도 문자열을 쓴다. 지문은 서비스 계정 이메일, FCM 프로젝트, OAuth 범위와 캐시 버전을 묶고, AAD는 이 값들과 지문, 행의 세대 값, 발급·만료 시각을 인증한다. 서비스 계정 키를 교체하면 새 설정의 지문이 달라져 이전 행을 쓰지 않고 새로 발급한다. 배포 중 이전 설정과 새 설정이 섞여도 각자 자기 행을 사용하므로 서로 덮어쓰지 않는다. 등록 키를 교체하거나 그 키만 유출돼도 새 OAuth 캐시에는 영향이 없다. 이전 키의 행은 자동 삭제하지 않으며, 행이 덮어쓰이거나 삭제된 뒤에도 D1 Time Travel에는 암호문이 최대 7일 남을 수 있다. 토큰 원문은 로그에 남기지 않는다.
- Worker는 접속 IP, User-Agent, 시간과 크기를 볼 수 있다. D1에는 푸시 암호문, 원본 IP, User-Agent를 저장하지 않는다. IP 대역 제한에는 UTC 날짜마다 달라지는 키 기반 가명 값만 쓰고, ASN 제한에는 날짜별 ASN과 집계 건수만 저장한다. 개별 등록 행에 ASN을 남기지 않는다. 구조화된 애플리케이션 오류 로그에는 토큰, 요청 헤더·본문, 원본 오류 메시지를 넣지 않는다. 호출 로그와 추적은 기본값에서 끈다. Cloudflare는 접속 IP를 처리하며, 추적을 켜면 [문서에 명시된](https://developers.cloudflare.com/workers/observability/traces/spans-and-attributes/) User-Agent, ASN·지역, URL, 요청/응답 크기·시간 등의 메타데이터가 남을 수 있다. 별도 계정 로그·보안 제품의 설정에 따라 IP 등이 보관될 수 있다. FCM은 기기 토큰과 암호문, 라우팅 식별자와 전송 메타데이터를 처리한다.
- Worker와 FCM은 앱의 `p256dh`·`auth`를 받지 않는다. 메시지를 읽거나 인증된 암호문을 새로 만들 수 없지만 전달을 지연·누락하거나 재전송할 수는 있다. 발신 토큰이 유출되면 해당 등록의 발신 한도를 소진하거나 등록을 해지할 수 있고, 관리 토큰이 유출되면 대상을 바꿀 수도 있다. OAuth·FCM 요청의 HTTPS 대상은 코드에 고정하며 리디렉션을 따르지 않는다.
- 앱 정합성을 검증하는 App Check는 넣지 않는다. IP 대역·ASN 제한은 정품 앱이나 FCM 토큰 소유를 보장하지 않는다. 분산 공격은 새 등록 슬롯을 먼저 소진하거나 Workers 요청 할당량 및 D1 처리 용량을 고갈시킬 수 있다. 공격자가 실제 자기 기기를 등록하고 발신 권한을 쓰는 경우도 계정의 공용 발신 예산을 쓸 수 있다. 이 제한은 **새 등록 쓰기**를 제한하는 것이지, 기존 발신 가용성을 모든 공격에서 보장하는 것은 아니다.

## 무료 할당량과 CPU

- [Workers Free](https://developers.cloudflare.com/workers/platform/limits/)는 계정당 하루 100,000건(UTC 자정 초기화), HTTP 요청과 Cron의 CPU는 각각 10ms/회, Cron은 계정당 5개까지다. 이 구현은 Cron 1개를 사용한다. 에러 응답도 요청 할당량에 포함되며 계정의 다른 Worker와 제한을 공유한다.
- [D1 Free](https://developers.cloudflare.com/d1/platform/pricing/)는 계정당 하루 읽기 500만 행, 쓰기 10만 행, [계정 저장 5GB·DB당 500MB](https://developers.cloudflare.com/d1/platform/limits/)까지다. 인덱스까지 포함한 쓰기 예산은 등록 최대 6행(등록·인덱스 3, 카운터 3), 일반 발신·`PATCH` 각 최대 2행(만료 인덱스 포함), 최초 수락 처리 최대 2행 추가, 해지 최대 3행, 만료 카운터 삭제 1행이다. 무효 FCM 등록에 보낸 경우 삭제까지 최대 5행이다. 읽기는 등록 상한 검사, 해시 조회, 만료·카운터 인덱스를 사용한다. 제한에 걸린 등록은 조회만 하고 쓰지 않는다.
- 기본값에서 새 등록 쓰기는 최대 6,000행/일이다. 이 중 카운터 갱신은 최대 3,000행이며, 하루에 만든 카운터는 최대 2,001개(전역 1개, IP 대역·ASN 각각 최대 1,000개)다. 정리는 매시 7분에만 실행하므로 등록과 카운터를 각각 250개씩 지울 때의 쓰기 상한은 `24 × (250 × 3 + 250) = 24,000`행/일이다. OAuth 갱신에 평상시 48행을 쓰면 발신·갱신·같은 계정의 기타 사용에 69,952행이 남는다. 이 예산은 계정에서 별도로 예약되지 않는다. 전역 상한을 `G`로 바꾸면 신규 등록 쓰기는 `6 × G`행/일, 신규 카운터는 `2 × G + 1`개/일이 최대다. 설정 상한인 2,000건에서는 신규 카운터가 하루 최대 4,001개로 Cron의 6,000개 정리 한도보다 적고, 등록·정리·평상시 OAuth 갱신 예산을 제외하면 쓰기 63,952행이 남는다. Cron이 밀리지 않으면 등록 상한 1,000건/일에서 활성 등록은 약 90,000개 수준에서 안정된다. 토큰 길이를 제한한 등록 행과 인덱스는 이 정도 규모에서 500MB보다 작을 것으로 예상하지만, 실제 DB 크기와 만료 적체는 운영 중 확인한다.
- 공유 OAuth 캐시는 FCM까지 진행하는 발신과 Cron마다 설정 지문에 해당하는 D1 행을 최대 하나 더 읽는다. 갱신 시 조건부 쓰기는 행을 최대 하나 더 읽을 수 있으며, 여러 isolate가 동시에 서명·발급해도 같은 세대의 행에는 한 요청만 쓴다. FCM `401`은 `fcm_unauthorized`로 집계한다. 발급 후 5분이 지나지 않은 토큰은 삭제하지 않고, 이후에는 당시 설정과 세대에 해당하는 행만 삭제한다. 따라서 권한 오류가 반복돼도 요청마다 발급해 쓰고 지우지 않는다. 무효화나 새 설정의 첫 발급은 추가 쓰기를 일으킬 수 있다. OAuth 캐시 읽기에 실패하면 같은 설정의 isolate 메모리에 있는 유효한 토큰을 쓰거나 직접 발급하고, 저장이나 캐시 삭제에 실패해도 원래 발신 결과를 바꾸지 않는다. `oauth_cache_storage_error`는 실패한 작업 종류만 기록한다. 등록 조회·한도에 필요한 D1은 여전히 필수다.
- 예시: 하루 등록 100건, `PATCH` 20건, 발신 10,000건(이 중 최초 수락 100건과 무효 삭제 10건), 수동 해지 10건, Cron 만료 등록 100개와 이전 카운터 최대 201개를 가정한다. HTTP는 10,130건이고 Cron은 48회다. D1 쓰기는 OAuth 갱신 48회를 기준으로 `21,401 + 48 = 21,449`행이다. OAuth 조회는 기존 예산에 최대 10,048행을 더하며, 조건부 쓰기나 삭제의 조회가 추가될 수 있다. 같은 계정의 다른 사용량을 합쳐 무료 한도 안이면 비용은 0이다. KV는 쓰지 않는다. [FCM](https://firebase.google.com/docs/projects/billing/firebase-pricing-plans)은 Spark에서도 무료이고 [전송 한도](https://firebase.google.com/docs/cloud-messaging/throttling-and-quotas)가 따로 적용된다.
- 모든 isolate는 D1의 OAuth 토큰을 만료 1분 전까지 재사용한다. 트리거 하나(`7,37 * * * *`, UTC)가 30분마다 실행되어 캐시가 없거나 만료까지 35분 이하일 때 토큰을 미리 갱신한다. Cron이 제때 성공하고 Google이 일반적인 1시간 토큰을 발급하면 예열 이후에는 발신 경로에서 JWT를 서명하지 않는다. 배포 직후, Cron 지연·실패, 짧은 토큰 수명이나 캐시 무효화가 있으면 발신이 직접 갱신할 수 있다.
- 운영 CPU는 시험 헤더로 한정한 `wrangler tail`에서 적중·미적중을 구분해 확인하고, Cron은 `oauth_cache_cron` 이벤트로 따로 확인한다. 이전 버전에서 적중 1건이 6ms였으며 미적중과 Cron CPU는 측정하지 못했다. Cron도 Free CPU 한도를 적용받는다. `npm run bench:crypto`는 가짜 Google 응답과 D1 대역을 사용하므로 운영 10ms 충족을 입증하지 않는다. 첫 발급이 한도를 넘는다면 기존 신뢰 호스트에서 단기 OAuth 토큰을 발급하는 대안을 검토한다.

## 로컬 확인과 배포 준비

`relay/`에서 Node `>=22.12`를 사용한다. `npm ci`, `npm run typecheck`, `npm test`, `npm run bench:crypto`로 확인한다. 테스트는 workerd와 로컬 D1, 합성 키와 가짜 OAuth·FCM을 사용하므로 계정이나 앱이 필요 없다. 게이트웨이의 등록 연결, 알림 발신, 복호화, 삭제까지 확인하려면 저장소 루트에서 `node relay/scripts/test-gateway-local.mjs`를 실행한다. 이 시험만 루프백 HTTP를 사용하며 릴리스 게이트웨이는 HTTPS만 사용한다.

승인 뒤 Firebase Spark 프로젝트에서 Android 앱과 Cloud Messaging API를 준비하고 `cloudmessaging.messages.create` 권한을 가진 전용 서비스 계정을 만든다. Workers Free에 신규 `beardr-push-relay` D1 DB를 만들고, `relay/wrangler.jsonc`에서 `database_id`와 `FCM_PROJECT_ID` 자리표시를 바꾼 뒤 `npx wrangler d1 migrations apply DB --remote`를 적용한다. 이미 배포한 DB에는 적용한 마이그레이션을 수정하지 말고, Worker를 재배포하기 전에 `0003_oauth_cache_v2.sql`까지 적용한다. `0002`에서 만든 테이블은 이전 Worker로 되돌릴 경우를 위해 그대로 둔다.

서비스 계정 메일과 PKCS#8 PEM 키는 `FCM_CLIENT_EMAIL`, `FCM_PRIVATE_KEY`로 준비한다. `FCM_REGISTRATION_KEYS`에는 버전마다 독립적인 무작위 32바이트 키를 64자 소문자 16진수로 인코딩한 JSON 객체(예: `{"v1":"<64hex>"}`)를 담는다. 교체할 때는 새 키를 키링에 추가하고 `FCM_REGISTRATION_KEY_VERSION`을 새 버전으로 바꾼다. 이전 키는 해당 버전의 모든 등록이 `PATCH`로 다시 암호화되거나 만료된 이후에 제거한다. 교체일 IP 대역 한도의 분리를 피하려면 UTC 자정 전에 이전·새 키를 함께 등록해 둔 뒤 날짜 경계에서 버전을 전환한다. ASN과 전역 일일 상한은 키 교체와 관계없이 적용된다.

최초 배포 명령은 `relay/`에서 `npx wrangler deploy --secrets-file <보호된-JSON-파일>`이다. 비밀 값은 저장소 밖의 권한이 제한된 파일로만 제공한다. 중계 도메인에서 [Pseudo IPv4의 `Overwrite Headers`](https://developers.cloudflare.com/fundamentals/reference/http-headers/#cf-connecting-ip)를 사용하지 않는다. 이 설정은 `CF-Connecting-IP`의 IPv6 주소를 가상 IPv4로 바꿔 /64 제한을 적용할 수 없게 한다. 배포할 때 `--tag`에 배포한 Git 커밋을 남긴다. 배포 후 주소를 앱과 게이트웨이에 고정하고 연동 완료 조건과 CPU 한도를 확인한다.
