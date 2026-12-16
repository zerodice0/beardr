# beardr Android 앱

Android에서 호스트와 페어링한 뒤 pane 목록을 보고 터미널에 연결한다.

## 빌드

JDK 17, Android SDK 36, NDK `28.2.13676358`, Rust의 `aarch64-linux-android`·`x86_64-linux-android` 타깃, `cargo-ndk`, `libclang`, Zig `0.17.0`이 필요하다. 필요한 경우 Android SDK는 환경 변수나 로컬 `local.properties`로 지정하고, Zig 실행 경로는 `ZIG`로 지정한다.

```sh
cd android
./gradlew :app:assembleDebug
```

Gradle은 `build-native.sh`를 실행한다. 이 스크립트는 고정 커밋의 공개 Ghostty 소스를 받아 양쪽 ABI의 `libghostty-vt.so`를 만들고 Rust 렌더러를 링크한다. 디버그 APK는 `app/build/outputs/apk/debug/app-debug.apk`에 생성된다. `zipalign -c -P 16 -v 4`와 APK에서 꺼낸 라이브러리에 대한 `readelf -lW`로 각각 ZIP과 ELF의 페이지 정렬을 확인한다.

## Google Play용 빌드

`./gradlew :app:bundleRelease`로 AAB를 만든다. 별도 설정이 없으면 서명하지 않는다. Play에 올릴 때는 [Play 앱 서명](https://developer.android.com/studio/publish/app-signing#app-signing-google-play)을 사용한다. 아래 환경 변수는 Google에 맡기는 앱 서명 키가 아닌 업로드 키에만 쓴다.

- `BEARDR_UPLOAD_STORE_FILE`: 저장소 밖 PKCS#12 키스토어의 절대 경로. 키 별칭은 `beardr-upload`다.
- `BEARDR_UPLOAD_STORE_PASSWORD_FILE`: 비밀번호 한 줄을 보관한 파일의 절대 경로. 대신 `BEARDR_UPLOAD_STORE_PASSWORD` 환경 변수를 쓸 수 있다. 키와 키스토어 비밀번호는 같다.
- `BEARDR_PRIVACY_POLICY_URL`: 공개 HTTPS 개인정보처리방침 주소. 환경 변수나 같은 이름의 Gradle 속성으로 지정한다. 서명하지 않는 빌드에서는 비우면 설정에서 항목을 숨긴다. 업로드 키로 서명하는 빌드에서는 비어 있으면 빌드가 실패한다.

키와 비밀번호는 저장소와 로그에 넣지 않는다. 키를 보관하는 디렉터리는 `0700`, 키스토어와 비밀번호 파일은 `0600`으로 두고, 별도 안전한 위치에 암호화해 백업한다.

`android/app/build.gradle.kts`의 `versionCode`는 1부터 시작하고, Play에 올리는 AAB마다 Play에 등록된 최댓값보다 1 높인다. 시험 트랙과 프로덕션은 번호를 공유한다. 이미 올린 빌드를 다른 트랙으로 승격할 때는 기존 AAB를 그대로 쓰며 번호를 올리지 않는다. 표시 버전인 `versionName`은 별도로 관리한다.

## 호스트 연결과 진단

PC에서 herdr를 실행하고, PC 터미널에서 다음 명령을 실행한다.

```sh
herdr plugin action invoke phone --plugin io.github.zerodice0.beardr
```

PC의 herdr 안에 **beardr: Phone setup** 플러그인 pane이 열린다. 이 pane은 앱이나 웹에는 표시되지 않는다. PC에 표시된 QR을 앱으로 스캔한다. QR을 스캔할 수 없다면 pane에 `code`를 입력해 발급받은 6자리 코드와 경로 없는 HTTPS 주소를 앱에 직접 입력한다. 게이트웨이가 앱 인증을 지원해야 한다. 이전 버전에서 연결한 호스트는 게이트웨이를 업데이트한 뒤 새 QR이나 코드로 한 번 다시 페어링한다. 이전 등록이 필요 없으면 호스트의 기기 목록에서 해지한다.

같은 LAN의 호스트는 Android 10 이상에서 연결할 수 있다. **beardr: Phone setup**에서 `Same LAN (app only)`을 고르고 LAN용 QR을 스캔한다. 직접 입력할 때는 pane에 `code`를 입력해 표시된 주소, TLS 공개키 지문, 6자리 코드를 앱에 입력한다. 게이트웨이를 다시 시작했을 때 같은 네트워크라고 확인되면 LAN이 자동으로 다시 켜진다. 같은 TLS 키를 쓰므로 다시 페어링하지 않아도 된다.

ZXing Android Embedded를 선택한 이유는 스캔이 무료이며 기기 안에서 끝나고, Google Play Services나 네트워크가 필요하지 않기 때문이다. Apache-2.0 고지는 APK에 함께 들어간다. 앱은 QR 스캔을 선택했을 때만 카메라 권한을 요청한다.

연결 진단의 게이트웨이 버전 항목은 현재 `/api/build` 응답으로 호환 여부를 확인한다. 이 값은 웹 프런트엔드의 빌드 ID이며 프로토콜 버전은 아니다. 진단 공유에는 알려진 오류 코드와 HTTP 상태, 앱 버전, Android API 수준, ABI, 이전 앱 종료 사유와 시각만 포함한다. Android 8~10에서는 이전 앱 종료 정보를 읽을 수 없다.

## 선택형 크래시 보고

`app/google-services.json`이 없으면 Firebase SDK와 Gradle 플러그인 없이 빌드한다. 파일은 버전 관리에 넣지 않는다. Firebase 프로젝트를 연결한 빌드에서도 Crashlytics 수집과 전송은 기본으로 꺼져 있다. 설정에서 동의한 경우에만 Crashlytics를 초기화한다. 앱은 Crashlytics에 사용자 ID, 터미널 내용, 호스트 주소나 토큰을 직접 추가하지 않는다. NDK 보고는 별도로 동의해야 한다. 네이티브 미니덤프에 스택 등 프로세스 메모리 일부가 들어가므로 터미널 내용, 주소 또는 토큰이 섞일 수 있다. 모드 변경에 앱 재시작이 필요할 수 있다.

[Firebase NDK 보고 문서](https://firebase.google.com/docs/crashlytics/ndk-reports)와 [Crashpad 미니덤프 설계](https://chromium.googlesource.com/crashpad/crashpad/+/HEAD/doc/overview_design.md)를 참고한다.

Firebase 프로젝트가 있는 빌드에서 배포용 AAB를 만든 뒤 같은 빌드의 NDK 심볼을 `./gradlew :app:uploadCrashlyticsSymbolFileRelease`로 업로드한다. Firebase 콘솔에서 심볼이 해석되는지 배포 전에 확인한다.

## 앱 알림

FCM을 연결하려면 `app/google-services.json`과 `-PbeardrPushRelayOrigin`(또는 `BEARDR_PUSH_RELAY_ORIGIN`)에 HTTPS 중계 주소를 설정한다. 게이트웨이와 앱은 `BEARDR_PUSH_RELAY_ORIGIN`에 반드시 같은 Worker origin을 지정해 빌드한다. 기본 중계 주소는 없다. 둘 중 하나라도 없으면 앱에서 알림을 켤 수 없다. 설정에서 호스트별로 알림을 켤 때에만 FCM 토큰을 요청한다.

## 게이트웨이 앱 인증

앱은 호스트 프로필마다 Android Keystore의 P-256 키를 만들고, 해당 공개키에 묶인 토큰을 암호화해 저장한다. HTTP와 WebSocket 업그레이드는 [앱 인증 프로토콜](../docs/app-auth.ko.md)에 따라 각각 새 nonce와 서명을 사용한다. 앱은 웹 쿠키를 쓰지 않는다. LAN 연결은 CA 대신 페어링할 때 확인한 TLS 공개키의 SPKI SHA-256 지문을 고정하고, TLS 1.3만 허용한다.

## Android 설정 변경과 자격 보호

Android 11 이상에서 OMP를 사용할 때는 화면 키보드를 열어도 원격 터미널의 행 수를 유지한다. 키보드가 입력란을 가리면 휴대전화에서 보이는 영역만 위로 옮긴다. 키보드를 닫으면 이전 출력을 스크롤한 위치를 바꾸지 않고 전체 화면을 다시 보여 준다.

회전, 창·화면 크기, 다크 모드 및 물리 키보드 변경은 Activity가 직접 처리한다. 이 변경에 따른 별도 리소스가 없는 고정 다크 화면이며, 진행 중인 터미널의 네이티브 렌더러와 IME 조합을 화면에서 떼지 않는 것이 목적이다. 화면이 다시 배치되면 새 크기를 터미널에 전달한다. 백그라운드에 들어가면 터미널 연결을 닫고 복귀할 때 새로 연결한다. 앱을 새로 열면 이 기기에 저장한 마지막 호스트와 pane을 연다. 저장한 pane을 열 수 없으면 머신을 구분하지 않고 같은 게이트웨이에서 열 수 있는 첫 pane을 목록 순서대로 선택한다. 연결에 실패하면 호스트 목록을 표시한다. 알림으로 들어왔는데 그 pane이 없으면 사이드바를 연다. herdr가 닫힌 pane의 식별자를 재사용하면 다른 pane이 열릴 수 있다. 저장하는 값은 식별자뿐이며, 화면이나 입력은 저장하거나 다시 보내지 않는다.

`setUnlockedDeviceRequired`는 아직 적용하지 않았다. Android 12~14의 키 동작 관련 알려진 문제를 피하고, 앱 푸시 수신 키와 대화형 앱 인증 키는 분리한다. 푸시 수신 키와 중계 관리 토큰은 Android Keystore로 암호화해 백업에서 제외하고, 알림에 터미널 자격을 담지 않는다. [Android 키 설정 제약](https://developer.android.com/reference/android/security/keystore/KeyGenParameterSpec.Builder#setUnlockedDeviceRequired(boolean))을 참고한다.
