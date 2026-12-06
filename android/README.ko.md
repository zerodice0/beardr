# Android 네이티브 스파이크

터미널 렌더링과 입력을 확인하기 위한 기술 실험이다. 배포용 첫 연결·페어링 절차는 여기에서 정하지 않는다. 주소와 코드는 기본값 없이 표시한다.

## 빌드

JDK 17, Android SDK 35, NDK `28.2.13676358`, Rust의 `aarch64-linux-android`·`x86_64-linux-android` 타깃, `cargo-ndk`, `libclang`, Zig `0.17.0`이 필요하다. 필요한 경우 Android SDK는 환경 변수나 로컬 `local.properties`로 지정하고, Zig 실행 경로는 `ZIG`로 지정한다.

```sh
cd android
./gradlew :app:assembleDebug
```

Gradle은 `build-native.sh`를 실행한다. 이 스크립트는 고정 커밋의 공개 Ghostty 소스를 받아 양쪽 ABI의 `libghostty-vt.so`를 만들고 Rust 렌더러를 링크한다. 디버그 APK는 `app/build/outputs/apk/debug/app-debug.apk`에 생성된다. `zipalign -c -P 16 -v 4`와 APK에서 꺼낸 라이브러리에 대한 `readelf -lW`로 각각 ZIP과 ELF의 페이지 정렬을 확인한다.

주소는 경로 없는 HTTPS origin을 입력한다. 디버그 APK만 루프백 HTTP를 허용한다. 임시 게이트웨이 시험에서는 로컬 ADB 리버스로 연결하고, 필요한 경우 디버그 앱에 adb 인자 `--es spikeAddress`로 격리 주소를 넘길 수 있다. 그래픽, QR 스캔, 푸시는 다루지 않는다.
