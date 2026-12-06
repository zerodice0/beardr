# beardr Android 앱

Android에서 호스트와 페어링한 뒤 pane 목록을 보고 터미널에 연결한다.

## 빌드

JDK 17, Android SDK 35, NDK `28.2.13676358`, Rust의 `aarch64-linux-android`·`x86_64-linux-android` 타깃, `cargo-ndk`, `libclang`, Zig `0.17.0`이 필요하다. 필요한 경우 Android SDK는 환경 변수나 로컬 `local.properties`로 지정하고, Zig 실행 경로는 `ZIG`로 지정한다.

```sh
cd android
./gradlew :app:assembleDebug
```

Gradle은 `build-native.sh`를 실행한다. 이 스크립트는 고정 커밋의 공개 Ghostty 소스를 받아 양쪽 ABI의 `libghostty-vt.so`를 만들고 Rust 렌더러를 링크한다. 디버그 APK는 `app/build/outputs/apk/debug/app-debug.apk`에 생성된다. `zipalign -c -P 16 -v 4`와 APK에서 꺼낸 라이브러리에 대한 `readelf -lW`로 각각 ZIP과 ELF의 페이지 정렬을 확인한다.

## 호스트 연결과 진단

호스트의 Phone setup에서 QR을 표시한다. 현재 게이트웨이에서는 호스트가 발급한 6자리 코드와 경로 없는 HTTPS 주소를 직접 입력하면 연결할 수 있다. 웹 QR은 읽을 수 있지만 현재의 코드 전용 API에서는 QR 비밀로 인증할 수 없다. LAN QR은 사설 IPv4 주소와 공개키 지문을 확인하는 데까지만 지원한다.

ZXing Android Embedded를 선택한 이유는 스캔이 무료이며 기기 안에서 끝나고, Google Play Services나 네트워크가 필요하지 않기 때문이다. Apache-2.0 고지는 APK에 함께 들어간다. 앱은 QR 스캔을 선택했을 때만 카메라 권한을 요청한다.

연결 진단의 게이트웨이 버전 항목은 현재 `/api/build` 응답으로 호환 여부를 확인한다. 이 값은 웹 프런트엔드의 빌드 ID이며 프로토콜 버전은 아니다. 진단 공유에는 알려진 오류 코드, 앱 버전, Android API 수준, ABI와 이전 앱 종료 사유만 포함한다.

## 선택형 크래시 보고

`app/google-services.json`이 없으면 Firebase SDK와 Gradle 플러그인 없이 빌드한다. 파일은 버전 관리에 넣지 않는다. Firebase 프로젝트를 연결한 빌드에서도 초기화와 전송은 기본으로 꺼져 있다. 사용자가 설정에서 동의하면 활성화한다. 앱은 Crashlytics에 사용자 ID, 터미널 내용, 호스트 주소나 토큰을 추가하지 않는다.

Firebase 프로젝트가 있는 빌드에서 배포용 AAB를 만든 뒤 같은 빌드의 NDK 심볼을 `./gradlew :app:uploadCrashlyticsSymbolFileRelease`로 업로드한다. Firebase 콘솔에서 심볼이 해석되는지 배포 전에 확인한다.

## 게이트웨이의 다음 인증 인터페이스

현재 `GatewayAuth` 구현은 `/api/devices/pair`가 돌려주는 웹용 기기 쿠키를 사용한다. 앱과 게이트웨이는 다음 단계에서 QR 비밀과 6자리 코드의 분리, 공개키 등록, 재사용을 막는 challenge와 서명할 바이트의 형식, 경로에 묶이는 토큰의 발급·만료·폐기, HTTP와 WebSocket 업그레이드의 검증 방법을 정해야 한다. LAN은 연결을 켜기 전에 양쪽 전송 경로 모두에서 SPKI SHA-256 고정을 적용해야 한다.
