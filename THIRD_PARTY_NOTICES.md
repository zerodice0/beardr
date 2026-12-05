# 제3자 코드 고지

beardr 자체 코드는 [MIT 라이선스](LICENSE)를 따른다. 아래 표는 현재 저장소에 복사한 코드와 스파이크에서 사용하거나 이후 작업에서 참고할 코드를 구분한다.

| 구성 요소 | 라이선스 | 사용 범위와 원문 |
| --- | --- | --- |
| Ghostty | MIT | 터미널 렌더러의 기반이다. [스파이크에서 사용한 ghostty-web 0.4.0의 Ghostty 라이선스](https://github.com/ghostty-org/ghostty/blob/5714ed07a1012573261b7b7e3ed2add9c1504496/LICENSE)와 [포크가 기반으로 삼는 v1.4.0의 라이선스](https://github.com/ghostty-org/ghostty/blob/v1.4.0/LICENSE)를 참고한다. |
| Wuffs | Apache-2.0 (원본은 MIT도 제공) | Ghostty v1.4.0의 이미지 디코딩 의존성이다. [Ghostty가 지정한 배포본](https://deps.files.ghostty.org/wuffs-7411f488fe2e2c205c3d3b3d28638b7356522930.tar.gz)의 `LICENSE`와 `LICENSE-APACHE`에 원문이 있다. |
| ghostty-web | MIT | 스파이크는 [coder/ghostty-web 0.4.0](https://github.com/coder/ghostty-web/blob/v0.4.0/LICENSE)을 내려받아 사용한다. beardr에서는 `zerodice0/ghostty-web` 포크를 사용할 예정이다. |
| Ovis (herdr-web-ui) | MIT | 웹 게이트웨이, 한글 입력, 브라우저의 ACK·페어링 흐름을 설계할 때 참고했다. [devswha/herdr-web-ui 라이선스](https://github.com/devswha/herdr-web-ui/blob/main/LICENSE)를 참고한다. |
| xterm.js PR #6090 | MIT | 한글 입력의 설계 참고 자료다. [PR #6090](https://github.com/xtermjs/xterm.js/pull/6090)과 [PR 브랜치의 라이선스](https://raw.githubusercontent.com/xtermjs/xterm.js/refs/pull/6090/head/LICENSE)를 참고한다. |
| herdr-terminal-android | MIT | SSH 및 페어링 crate를 복사했다. 아래에 원본 경로와 커밋을 기록했다. |
| `herdr-gen1` (herdr 유래) | Apache-2.0 | **아직 포함하지 않았다.** herdr-terminal-android는 이 crate를 herdr v0.9.5의 프로토콜에서 추출했다. [herdr 원본 커밋의 라이선스](https://github.com/herdrdev/herdr/blob/2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01/LICENSE)를 참고한다. |
| D2KodingLigature Nerd Font Mono | OFL-1.1 | 터미널의 웹 글꼴이다. [Nerd Fonts v3.5.1의 D2Coding.tar.xz](https://github.com/ryanoasis/nerd-fonts/releases/download/v3.5.1/D2Coding.tar.xz)에 든 `D2KodingLigatureNerdFontMono-Regular.ttf`와 `D2KodingLigatureNerdFontMono-Bold.ttf`를 서브셋 없이 WOFF2로 변환했다. [OFL 원문](frontend/public/fonts/OFL-D2Coding.txt)과 [아이콘 세트별 출처를 담은 배포본 README](frontend/public/fonts/D2Coding-Nerd-Fonts-README.md)를 함께 배포한다. |

## herdr-terminal-android에서 복사한 코드

- 원본 저장소: `herdr-terminal-android`, 커밋 `3e2f57f468388414d5e8fa36541076d2f6e24c2c`.
- 원본 경로: `crates/herdr-ssh`, `crates/herdr-pairing`. beardr에서도 같은 경로를 쓴다.
- 라이선스: MIT. 원본의 `Copyright (c) 2026 zerodice0` 고지를 포함한 전문을 루트 [LICENSE](LICENSE)에 그대로 보존했다.
- 각 crate의 외부 의존성과 해석한 버전은 crate의 `Cargo.toml` 및 루트 `Cargo.lock`에 기록했다. 해당 패키지의 라이선스와 고지는 각 배포본을 따른다.
