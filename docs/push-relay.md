# Android 푸시 중계 프로토콜 (v1)

앱은 FCM 등록 토큰을 Cloudflare Worker에 보낸다. Worker는 앱에 발신 권한 토큰과 관리 토큰을 발급한다. 앱은 인증된 페어링 경로로 발신 권한 토큰만 게이트웨이에 넘긴다. 게이트웨이는 앱이 별도로 제공한 `p256dh`·`auth`로 메시지를 암호화한 뒤 Worker에 보낸다. Worker는 암호문을 FCM 데이터 메시지로 전달한다. 이 변경에는 Android 앱과 Rust 게이트웨이 연동이 포함되지 않는다.

## HTTP API

중계 주소는 HTTPS로 고정한다. 게이트웨이는 빌드에 고정한 주소만 사용하고 기기가 보낸 주소나 리디렉션을 따르지 않는다. 아래 토큰은 각각 독립적으로 생성한 256비트 난수를 소문자 16진수 64자로 인코딩한 것이다. 보호된 요청에는 `Authorization: Bearer <token>`을 보낸다. 토큰을 URL, 로그, 오류 보고에 넣지 않는다. 본문이 필요한 요청은 `Content-Type: application/json`을 쓰며, UTF-8 JSON 객체에 명시된 필드만 넣는다. Worker는 본문을 8,192바이트로 제한하고 응답에 `Cache-Control: no-store`를 보낸다.

| 요청 | 인증 | JSON 본문 | 성공 응답 |
|---|---|---|---|
| `POST /v1/registrations` | 없음 | `{"fcm_token":"<FCM 등록 토큰>"}` | `201` `{"send_token":"…","manage_token":"…"}` |
| `PATCH /v1/registrations` | `manage_token` | `{"fcm_token":"<새 FCM 등록 토큰>"}` | `204`, 본문 없음. 두 권한 토큰과 발신 횟수는 유지한다. |
| `DELETE /v1/registrations` | `manage_token` 또는 `send_token` | 없음 | `204`, 본문 없음. 등록을 지우고 두 권한을 해지한다. 형식이 맞는 토큰에 대해서는 이미 없더라도 같은 응답을 반환한다. |
| `POST /v1/send` | `send_token` | `{"ciphertext":"<base64url로 인코딩한 암호문>"}` | `202` `{"status":"accepted"}`. FCM이 요청을 수락했으며, 기기가 수신했음을 뜻하지는 않는다. |

- `fcm_token`은 공백 없는 출력 가능 ASCII 1~2,048자로 받는다. Worker는 등록 시점에 FCM으로 검증 요청을 보내지 않는다. 등록을 다시 요청하면 새 권한을 발급하므로 이전 권한은 별도로 해지해야 한다. 앱은 관리 토큰을 안전하게 보관하고, FCM 토큰이 바뀌면 `PATCH`를 사용한다.
- `ciphertext`는 기존 게이트웨이의 `encrypted_message`가 만드는 [RFC 8291](https://www.rfc-editor.org/rfc/rfc8291.html) `aes128gcm` 바이트열(헤더와 암호문 포함)을 패딩 없는 표준 base64url로 인코딩한 값이다. 최대 4,000자(디코딩하면 최대 3,000바이트)를 받는다. 앱은 복호화·인증에 성공한 뒤에만 암호화된 본문에 들어 있는 발신 시각과 nonce를 검증해 오래된 메시지와 재전송을 거부해야 한다. 시각 허용 폭과 nonce 보유 기간은 앱·게이트웨이 연동에서 함께 정한다.
- Worker는 FCM HTTP v1에 `message.data.ciphertext`만 보내고 `notification`을 설정하지 않는다. Android TTL은 300초다. 데이터 키(10바이트)와 값(최대 4,000바이트)의 합은 FCM의 기기 대상 4,096바이트 한도 이하다. Worker는 앱의 복호화 키를 받거나 암호문의 유효성을 검사하지 않는다.
- 발신 토큰 하나당 UTC 분 경계를 기준으로 10번까지 발신을 시도할 수 있다. FCM에 실패한 시도도 포함한다. D1에서 한 문장으로 횟수를 갱신하므로 동시에 요청해도 같은 분의 제한을 넘지 않는다. 분 경계 전후에는 짧은 시간에 두 분의 허용량을 쓸 수 있다.

### 오류

아래 응답 본문은 `{"error":"<코드>"}`다. Worker에 도달하기 전에 Cloudflare가 거부한 응답은 이 형식을 따르지 않을 수 있다.

| 상태 | 코드 | 처리 |
|---|---|---|
| `400` | `invalid_json`, `invalid_fcm_token`, `invalid_ciphertext` | 본문이나 인코딩을 고친다. |
| `401` | `invalid_token` | `WWW-Authenticate: Bearer`를 반환한다. 사용한 토큰의 종류와 등록 상태를 확인한다. |
| `404` / `405` | `not_found` / `method_not_allowed` | 경로 또는 메서드를 고친다(`405`는 `Allow` 포함). |
| `409` | `registration_changed` | FCM 응답을 기다리는 동안 갱신·해지되어 이전 대상으로부터 받은 오류가 현재 등록에는 적용되지 않았다. 발신이 여전히 필요하면 상태를 확인한 뒤 다시 시도한다. |
| `410` | `unregistered` | FCM HTTP `404`에 형식이 맞는 `FcmError.UNREGISTERED`가 들어 있으면 해당 등록을 삭제한다. 앱이 새로 등록하고 새 발신 토큰을 공유해야 한다. 일반 `404`나 `INVALID_ARGUMENT`은 등록을 지우지 않는다. |
| `413` / `415` | `too_large`, `ciphertext_too_large` / `unsupported_media_type` | 본문·암호문 크기나 `Content-Type`을 고친다. |
| `429` | `rate_limited` | 다음 UTC 분 경계까지 `Retry-After`(초)만큼 기다린다. |
| `500` | `internal_error` | 중계 설정 또는 내부 오류를 확인한다. |
| `502` | `fcm_rejected` | FCM이 요청을 거부했다. 배포 설정과 메시지를 확인하고 무조건 재시도하지 않는다. |
| `503` | `storage_unavailable`, `fcm_unavailable` | D1 오류, OAuth 실패, FCM `401`·`429`·`5xx` 또는 네트워크 오류다. 제한된 횟수만 지수적으로 간격을 늘리고, D1 일일 한도에 걸렸다면 UTC 자정까지 기다린다. |

Worker가 푸시를 큐에 보관하거나 자동 재시도하지는 않는다. 타임아웃 뒤에도 FCM이 받은 메시지가 도착할 수 있다. 같은 이벤트를 재시도할 때는 같은 nonce가 들어 있는 암호문을 사용한다. 갱신·해지 전에 이미 대상을 조회한 발신과 FCM에 접수된 메시지는 취소할 수 없다.

## 보안과 개인정보

- D1에는 발신·관리 토큰의 용도를 구분한 SHA-256 해시만 저장한다. 원문은 등록 응답에만 나간다. FCM 등록 토큰은 HTTP v1에 원문을 보내야 하므로 해시 대신 Worker 비밀 키로 AES-256-GCM 암호화해 저장한다. 권한 해지는 현재 등록에서 행을 삭제한다. D1 무료 플랜의 [Time Travel](https://developers.cloudflare.com/d1/reference/time-travel/)에는 이전 데이터가 최대 7일 남을 수 있다. 현재 구현은 등록의 자동 만료 정책이 없으므로 명시적으로 해지하거나 FCM 무효 응답을 받아야 삭제한다. 페어링·기기 인증 토큰은 이 중계 권한과 별개다.
- Worker는 요청을 처리할 때 FCM 등록 토큰, 게이트웨이·앱의 접속 IP, 암호문 크기, 요청 시각을 알 수 있다. D1은 권한 해시, 암호화한 FCM 토큰, 등록 판별 값과 발신 횟수·최근 발신 분만 보관한다. 암호문이나 IP는 D1에 저장하지 않는다. Worker는 토큰·본문을 로그에 남기지 않는다. 호출 로그는 끄고 CPU 점검을 위해 트레이스를 1% 표본으로 수집한다. Cloudflare와 Google은 각각 처리하는 요청의 연결 정보와 메타데이터를 볼 수 있다.
- Worker와 FCM은 `p256dh`·`auth`를 받지 않는다. 해당 키와 `auth` 비밀이 유출되지 않았다면 메시지 내용을 읽거나 앱의 인증을 통과할 새 암호문을 만들 수 없다. 다만 전달을 지연·누락하거나 이미 받은 암호문을 재전송할 수 있다. 발신 권한이 유출되면 공격자가 해당 등록의 발신 할당량을 소진하거나 해지할 수 있고, 관리 권한이 유출되면 전달 대상도 바꿀 수 있다. 앱은 알 수 없는 발신자의 임의 데이터 메시지를 표시하지 않는다.
- Worker가 외부로 요청하는 곳은 Google OAuth 및 FCM HTTPS 엔드포인트로 고정한다. 요청의 필드로 대상 주소나 프로젝트를 바꾸지 못하며 리디렉션도 따르지 않는다.

### 앱 정합성 확인 제안 (구현하지 않음)

현재 공개 등록은 앱 정합성을 확인하지 않는다. IP를 바꾸거나 등록을 반복하는 클라이언트는 토큰별 제한과 별개로 Worker·D1 무료 할당량을 소진시킬 수 있다. 공개 운영 전에 Google Play 배포 앱에 [Firebase App Check의 Play Integrity 제공자](https://firebase.google.com/docs/app-check/android/play-integrity-provider)를 적용하는 것을 권한다. [표준 Play Integrity API의 기본 할당량](https://firebase.google.com/docs/app-check)은 하루 10,000회다. 앱은 등록 시 App Check 토큰을 보내고, Worker는 고정 JWKS의 공개키를 캐시해 서명·만료·발급자·대상 프로젝트·앱 ID를 검증하는 방식으로 운영할 수 있다([커스텀 백엔드 검증](https://firebase.google.com/docs/app-check/custom-resource-backend)). 정책을 엄격히 하면 Play 밖에서 설치한 앱은 등록하지 못할 수 있다. App Check만으로 FCM 토큰 소유를 증명하거나 재사용과 할당량 고갈을 막지는 못하므로, 공개 전 등록 남용 제한도 따로 검토한다.

## 무료 할당량과 CPU

- [Workers Free](https://developers.cloudflare.com/workers/platform/limits/)는 하루 요청 100,000건(UTC 자정 초기화), 요청당 CPU 10ms다. 상태 오류를 돌려준 요청도 할당량을 사용한다. 요청 한도를 넘으면 Cloudflare 오류 `1027`, CPU를 초과하면 `1102`가 발생할 수 있다. 대기 시간은 CPU 시간과 다르다.
- [D1 Free 요금](https://developers.cloudflare.com/d1/platform/pricing/)은 하루 읽기 500만 행·쓰기 10만 행(UTC 자정 초기화)이고, 저장은 [계정 합계 5GB, DB당 500MB](https://developers.cloudflare.com/d1/platform/limits/)까지다. 쓰기 예산은 등록 2행, 갱신 또는 제한 내 발신 1행, 삭제 최대 2행(인덱스 포함)으로 잡는다. `UNREGISTERED`인 발신은 삭제까지 최대 3행이다. 한도를 이유로 D1이 쿼리를 거부하면 Worker는 `503 storage_unavailable`을 반환한다. 저장 공간이 부족하면 정리하기 전까지 새 등록 등이 실패한다. KV와 유료 서비스는 추가하지 않는다.
- 예를 들어 하루에 등록 100건, 갱신 20건, 발신 10,000건, 수동 해지 10건이 있고 발신 중 10건이 무효 토큰으로 삭제된다면 Worker 요청은 10,130건, D1 쓰기는 최대 약 10,260행이다. 계정의 다른 사용량이 없고 무료 한도 안이라면 비용은 0이다. 발신 약 1건당 D1 1행을 쓰므로 등록·삭제가 많으면 Worker 요청보다 D1 쓰기 한도에 먼저 닿을 수 있다. [Firebase Cloud Messaging](https://firebase.google.com/docs/projects/billing/firebase-pricing-plans)은 Spark에서도 무료이고, [FCM 전송 한도](https://firebase.google.com/docs/cloud-messaging/throttling-and-quotas)는 따로 적용된다.
- Worker는 WebCrypto로 서비스 계정 JWT를 RS256 서명해 OAuth 액세스 토큰을 받고, 만료 1분 전까지 같은 isolate에서 재사용한다. 동시 첫 요청이나 다른 isolate는 별도로 발급할 수 있다. 로컬 `cd relay && npm run bench:crypto`(Node 26, RSA 2,048비트, 각 100회)에서 키 읽기·서명의 최초 프로세스 CPU는 **7.413ms**(p95 1.593ms), 캐시가 비어 있는 FCM 전달 경로는 **최초 30.115ms**(p95 2.713ms), 캐시 경로는 **p95 0.143ms**였다. 최초 전달 경로는 Node의 초기 Fetch 준비 비용을 포함한다. Google은 가짜 응답으로 대체했고 D1은 이 측정에서 제외했다. Node 프로세스 전체 CPU를 잰 값이라 운영 Worker가 10ms를 지킨다는 근거는 아니다. 로컬 workerd의 Tail 이벤트는 이 환경에서 CPU·경과 시간을 0으로 반환했다.
- 승인된 시험 배포에서 캐시가 없는 요청과 재사용 요청을 구분해 [트레이스의 `cloudflare.cpu_time_ms`](https://developers.cloudflare.com/workers/observability/traces/spans-and-attributes/)로 확인한다. 최초 발급 경로가 10ms를 넘으면, 기존 상시 운영 호스트가 있는 경우 그 호스트에 서비스 계정 키를 두고 만료 직전의 단기 OAuth 토큰만 인증된 HTTPS로 Worker에 제공하는 방식을 우선 검토한다. 이 경우 게이트웨이에 FCM 등록 토큰을 공개하지 않으며 Worker 요청에서 RSA 서명을 뺄 수 있다. 운영 호스트가 없으면 무과금 조건을 유지하면서 해당 구성을 보장할 수 없으므로 실제 CPU 검증 전에는 공개하지 않는다.

## 로컬 확인과 배포 준비

`relay/`에서 Node `>=22.12`를 사용해 `npm ci`, `npm run typecheck`, `npm test`, `npm run bench:crypto`를 실행한다. 테스트는 workerd와 로컬 D1을 이용하며 가짜 OAuth·FCM과 테스트용 키만 쓰므로 계정이나 앱이 필요 없다.

실제 배포는 별도 승인 뒤에 한다. 개발자는 Firebase Spark 프로젝트에 Android 앱을 등록하고, Cloud Messaging API를 켜고, 해당 프로젝트에 FCM 전송 권한(`cloudmessaging.messages.create`)을 가진 전용 서비스 계정을 준비한다. Workers Free 계정에서 `beardr-push-relay` D1 DB를 만든 뒤 `relay/wrangler.jsonc`에서 `database_id`와 `FCM_PROJECT_ID` 자리표시를 바꾸고 `npx wrangler d1 migrations apply DB --remote`를 적용한다. 서비스 계정 메일과 PKCS#8 PEM 키는 `FCM_CLIENT_EMAIL`, `FCM_PRIVATE_KEY`로, 무작위 32바이트를 소문자 16진수 64자로 인코딩한 값은 `FCM_REGISTRATION_KEY`로 저장한다. 이 키를 바꾸면 기존 등록은 복호화할 수 없으므로 전환 계획이 필요하다.

최초 승인 배포 명령은 `relay/`에서 `npx wrangler deploy --secrets-file <보호된-JSON-파일>`이다. 비밀 값은 저장소 밖의 접근 권한이 제한된 파일로 제공하고 커밋하지 않는다. 배포 뒤에는 HTTPS 중계 주소를 앱과 게이트웨이에 고정하고, 앱 수신·복호화·재전송 차단과 캐시가 비어 있는 발신의 CPU를 검증한다. 실제 프로젝트 생성, 로그인, 원격 마이그레이션, 비밀 값 등록, 배포는 이 작업에서 하지 않았다.
