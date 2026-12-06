# beardr

beardr(bear + herdr)는 herdr pane을 원격에서 보고 입력하는 최소 클라이언트다. 계획과 고정된 결정은 `docs/plan.ko.md`에 있다. 작업 전에 먼저 읽는다.

## 범위

- 넣는 것: pane 목록, `herdr terminal attach` 터미널(ghostty-web), 편집할 수 있는 키 바, 한글 입력, 앱 QR 페어링, 웹 최소 게이트웨이, pane 상태를 알리는 웹 푸시.
- 에이전트는 pi가 우선이다. Claude Code와 Codex는 기본 동작만 보장한다.
- Ovis(herdr-web-ui)에 있다는 이유로 기능을 넣지 않는다. 채팅, 파일 보기, 사용량, 음성 입력, 워크스페이스 관리, 입력 줄 모드, 테마는 범위 밖이다. 필요해 보이면 사용자에게 먼저 묻는다.

## 저장소 구성

- 이 저장소(MIT): Android 네이티브 앱(Kotlin + NDK, libghostty-vt, 2026-12-06 Tauri 2에서 변경), 웹 게이트웨이(Rust), 호스트 도우미, 웹 프런트엔드.
- 터미널 렌더러: `zerodice0/ghostty-web` 포크(로컬 `../beardr-ghostty-web`). Ghostty v1.4.0 업그레이드와 Kitty 이미지 그리기를 브랜치로 관리하고, 이 저장소는 특정 커밋을 고정해 쓴다.
- herdr-terminal-android의 `herdr-ssh`, `herdr-pairing`은 이 저장소로 복사해 쓰고 출처를 `THIRD_PARTY_NOTICES.md`에 남긴다. 공개 저장소에서 빌드되지 않는 경로 의존성을 두지 않는다.

## 시험 격리

- SSH 시험은 127.0.0.1에 사용자 권한으로 띄운 임시 sshd(임시 호스트 키, 임시 `AuthorizedKeysFile`)만 쓴다. `~/.ssh`, `/etc/ssh`, 시스템 sshd를 건드리지 않는다.
- herdr 시험은 격리된 named session에서만 한다. 사용자의 기본 세션 pane에 attach하거나 키를 보내지 않는다.
- pi를 시험할 때 프롬프트를 제출해 모델을 호출하지 않는다.
- 시험이 끝나면 sshd, herdr 세션, 서버, 브라우저를 정리한다. 실패로 중단해도 정리한다.
- 스파이크 로그와 스크린샷은 `spike/output/`에 두고 커밋하지 않는다.

## 공개

- 공개 시점은 1단계(공통 프런트엔드)가 끝나 README대로 빌드하면 화면이 뜰 때다. 그 전에는 GitHub에 push하지 않는다.
- 공개 전에 커밋 기록의 비밀 값, 호스트 이름, tailnet 주소, 홈 경로를 점검하고 보안 검토를 받는다.
- 가져온 코드(Ghostty, Wuffs, ghostty-web, Ovis, xterm PR #6090, herdr-terminal-android)의 라이선스 고지를 `THIRD_PARTY_NOTICES.md`에 유지한다.
