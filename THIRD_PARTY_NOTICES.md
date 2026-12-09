# 제3자 코드 고지

beardr 자체 코드는 [MIT 라이선스](LICENSE)를 따른다. 아래 표는 현재 저장소에 복사한 코드와 스파이크에서 사용하거나 이후 작업에서 참고할 코드를 구분한다.

| 구성 요소 | 라이선스 | 사용 범위와 원문 |
| --- | --- | --- |
| Ghostty | MIT | 터미널 렌더러의 기반이다. [스파이크에서 사용한 ghostty-web 0.4.0의 Ghostty 라이선스](https://github.com/ghostty-org/ghostty/blob/5714ed07a1012573261b7b7e3ed2add9c1504496/LICENSE)와 [포크가 기반으로 삼는 v1.4.0의 라이선스](https://github.com/ghostty-org/ghostty/blob/v1.4.0/LICENSE)를 참고한다. |
| Wuffs | Apache-2.0 (원본은 MIT도 제공) | Ghostty v1.4.0의 이미지 디코딩 의존성이다. [Ghostty가 지정한 배포본](https://deps.files.ghostty.org/wuffs-7411f488fe2e2c205c3d3b3d28638b7356522930.tar.gz)의 `LICENSE`와 `LICENSE-APACHE`에 원문이 있다. |
| ghostty-web | MIT | beardr 웹은 `@zerodice0/ghostty-web` 포크를 사용한다. 릴리스의 `GHOSTTY-WEB-NOTICES.md`에 WebAssembly로 포함한 Ghostty와 Wuffs의 고지 원문을 싣는다. [Coder 원본 라이선스](https://github.com/coder/ghostty-web/blob/v0.4.0/LICENSE)도 참고할 수 있다. |
| Ovis (herdr-web-ui) | MIT | 웹 게이트웨이, 한글 입력, 브라우저의 ACK·페어링 흐름을 설계할 때 참고했다. [devswha/herdr-web-ui 라이선스](https://github.com/devswha/herdr-web-ui/blob/main/LICENSE)를 참고한다. |
| xterm.js PR #6090 | MIT | 한글 입력의 설계 참고 자료다. [PR #6090](https://github.com/xtermjs/xterm.js/pull/6090)과 [PR 브랜치의 라이선스](https://raw.githubusercontent.com/xtermjs/xterm.js/refs/pull/6090/head/LICENSE)를 참고한다. |
| herdr-terminal-android | MIT | SSH 및 페어링 crate를 복사했다. 아래에 원본 경로와 커밋을 기록했다. |
| `herdr-gen1` (herdr 유래) | Apache-2.0 | **아직 포함하지 않았다.** herdr-terminal-android는 이 crate를 herdr v0.9.5의 프로토콜에서 추출했다. [herdr 원본 커밋의 라이선스](https://github.com/herdrdev/herdr/blob/2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01/LICENSE)를 참고한다. |
| D2KodingLigature Nerd Font Mono | OFL-1.1 | 웹과 Android 터미널의 글꼴이다. [Nerd Fonts v3.5.1의 D2Coding.tar.xz](https://github.com/ryanoasis/nerd-fonts/releases/download/v3.5.1/D2Coding.tar.xz)에 든 `D2KodingLigatureNerdFontMono-Regular.ttf`와 `D2KodingLigatureNerdFontMono-Bold.ttf`를 서브셋 없이 WOFF2로 변환했다. [OFL 원문](frontend/public/fonts/OFL-D2Coding.txt)과 [아이콘 세트별 출처를 담은 배포본 README](frontend/public/fonts/D2Coding-Nerd-Fonts-README.md)를 함께 배포한다. |

## 게이트웨이 바이너리 배포

- 그래픽 자산의 zlib 압축에는 [`flate2`](https://github.com/rust-lang/flate2-rs)(MIT 또는 Apache-2.0)와 Rust 구현인 [`zlib-rs`](https://github.com/trifectatechfoundation/zlib-rs)(Zlib)를 사용한다. 라이선스 원문은 아래 Rust 라이선스 목록에 포함된다.
- 게이트웨이의 앱 인증은 RustCrypto `p256` 0.13과 `sha2`(MIT 또는 Apache-2.0), `subtle`(BSD-3-Clause)을 사용한다. HTTP 본문 프레임에는 `http-body-util`(MIT)을 사용한다. 잠금 파일에 있던 의존성이며, 릴리스에는 아래 Rust 라이선스 목록이 포함된다.
- LAN 리스너는 `rcgen`(MIT 또는 Apache-2.0)으로 자체 서명 인증서를 만들고, `rustls`(Apache-2.0, ISC 또는 MIT)와 `tokio-rustls`(MIT 또는 Apache-2.0)로 TLS를 처리한다. 인증서 유효 기간을 계산하는 `time`(MIT 또는 Apache-2.0)과 간접 의존성을 포함해 아래 Rust 라이선스 목록에 고지를 싣는다.
- `BUNDLED-RUST-LICENSES.md`는 빌드 대상과 기능에 맞는 Rust 의존성 목록 및 라이선스 원문을 cargo-about으로 생성한 파일이다. Android 푸시 게이트웨이는 기존 Rust 의존성인 [`ece`](https://crates.io/crates/ece)(MPL-2.0)와 [`httpdate`](https://crates.io/crates/httpdate)(MIT 또는 Apache-2.0)를 직접 사용한다.
- `frontend/dist/BUNDLED-NPM-LICENSES.md`는 실제 웹 번들에 들어간 npm 패키지의 버전과 라이선스를 Vite가 생성한 파일이다. 웹 글꼴과 같이 JavaScript 모듈 밖에서 제공하는 파일의 고지는 위 표의 위치에 함께 들어 있다.
- `OPENSSL-LICENSE.txt`에는 정적으로 링크한 OpenSSL의 라이선스 원문을 싣는다. Linux에는 `MUSL-COPYRIGHT.txt`도 함께 싣는다.

## herdr-terminal-android에서 복사한 코드

- 원본 저장소: `herdr-terminal-android`, 커밋 `3e2f57f468388414d5e8fa36541076d2f6e24c2c`.
- 원본 경로: `crates/herdr-ssh`, `crates/herdr-pairing`. beardr에서도 같은 경로를 쓴다.
- 라이선스: MIT. 원본의 `Copyright (c) 2026 zerodice0` 고지를 포함한 전문을 루트 [LICENSE](LICENSE)에 그대로 보존했다.
- 각 crate의 외부 의존성과 해석한 버전은 crate의 `Cargo.toml` 및 루트 `Cargo.lock`에 기록했다. 게이트웨이 바이너리에 포함된 의존성의 라이선스는 위 배포 고지에 싣는다.

## Android 네이티브 스파이크

- 같은 `herdr-terminal-android` 커밋의 `crates/herdr-android/src/`에서 GLES 3 렌더러, swash 글꼴 처리와 기호, 셀 그리기를 이식했다. 원본 터미널 모델 대신 Ghostty의 C 렌더 상태와 셀 너비를 사용한다. `android/app/src/main/java/`에서 시스템 글꼴 래스터화, IME 편집 버퍼, 키 바와 Keystore 구현을 가져와 이 앱에 맞췄다. 원본의 MIT 고지는 루트 [LICENSE](LICENSE)에 보존했다.
- Android `libghostty-vt.so`는 [Ghostty `83fb956`](https://github.com/ghostty-org/ghostty/blob/83fb95624b0439ee660c2679b43b38c8b63769cd/LICENSE)의 MIT 소스에서 빌드한다. 빌드 시 Android용 SONAME의 버전 접미사만 제거한다. Ghostty의 LICENSE를 APK에 포함한다.
- Android는 동일한 D2KodingLigature Nerd Font Mono를 TTF로 포함한다. 별도의 `Herdr Symbols` 폴백은 [Nerd Fonts 3.4.0](https://github.com/ryanoasis/nerd-fonts/releases/tag/v3.4.0)의 허용 기호와 [공식 Font Awesome Free 6.5.1](https://github.com/FortAwesome/Font-Awesome/releases/tag/6.5.1) 글꼴에서 가져온 기호를 담는다. Font Awesome의 SVG·JS는 포함하지 않는다. OFL과 구성 요소별 고지는 `android/licenses/`에 있으며 APK에 포함한다. Android 시스템 글꼴은 런타임에 참조하며 재배포하지 않는다.
- Gradle Wrapper와 Android Gradle Plugin, Kotlin 표준 라이브러리와 OkHttp는 Apache-2.0 라이선스다. Rust 의존성과 버전은 `android/native/Cargo.lock`에 기록했다.
- Android 앱은 [ZXing Android Embedded 4.3.0](https://github.com/journeyapps/zxing-android-embedded/tree/v4.3.0)과 [ZXing Core 3.4.1](https://github.com/zxing/zxing/tree/zxing-3.4.1)을 사용한다. 둘 다 Apache-2.0이다. 라이선스와 ZXing Core의 NOTICE는 `android/licenses/`와 APK에 포함한다.
