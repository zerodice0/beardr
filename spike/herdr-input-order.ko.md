# herdr 0.9.5 입력 순서 측정

`python3 spike/herdr_input_order.py`로 재현할 수 있다. 스크립트는 임시 HOME과 XDG 디렉터리에 named session을 띄운다. raw 모드의 Python pane이 받은 바이트를 기록하며, 실제 에이전트나 모델은 호출하지 않는다. JSON을 저장하려면 `spike/output/herdr-input-order.json`으로 리디렉션한다.

## 글자 직후 Shift+Enter

각 시행에서 `lettersNNNN`을 보낸 직후 `pane.send_keys(["shift+enter"])`를 호출했다. 지연은 글자 전송 시작부터 Python이 글자와 키의 바이트를 모두 기록할 때까지다. 이 모드에서 Shift+Enter는 `0d`였다.

| 글자 경로 | 시행 | 완전 역전 | 그 밖의 순서 이상 | 중앙값 / p95 / 최대 (ms) |
| --- | ---: | ---: | ---: | --- |
| attach PTY | 400 | 2 (0.5%) | 1 | 0.195 / 0.375 / 2.687 |
| `pane.send_text` | 400 | 0 | 0 | 0.350 / 0.641 / 2.700 |

별도의 초기 실행에서는 attach에서 6/400회가 완전히 역전됐고 `pane.send_text`에서는 역전을 관찰하지 못했다. 역전율은 환경과 스케줄링에 따라 달라지며, 400회 무실패가 순서 보장을 뜻하지는 않는다.

## pane에 도착한 바이트

| 입력 | 두 경로의 도착 바이트 (16진수) |
| --- | --- |
| `한글` (일반·Kitty) | `ed959ceab880` |
| `🙂🧸` (일반·Kitty) | `f09f9982f09fa7b8` |
| NUL, Ctrl+C, Ctrl+D, 탭, CR, LF, DEL (일반·Kitty) | `000304090d0a7f` |
| bracketed paste 활성 상태에서 wrapper 안의 `a\r\nb` | `1b5b3230307e610d0a621b5b3230317e` |
| bracketed paste 비활성 상태에서 동일 입력 | attach `610d0a62`; `send_text` `1b5b3230307e610d0a621b5b3230317e` |
| 인코딩된 Kitty 키 `ESC[13;2u` | `1b5b31333b3275` |

## 포화

pane의 읽기를 멈추고, raw Python 프로세스를 합성 에이전트로 표시한 뒤 128 KiB 합성 제출로 herdr PTY 액터가 데이터 큐를 비우지 못하게 했다. 각 경로에서 4,096바이트 요청을 1,200회 전송한 뒤 pane 읽기를 재개했다. 지연은 호출이 로컬에서 끝나거나 RPC 응답을 받기까지의 시간이다.

| 경로 | 제출 바이트 | 수신 바이트 | 실패 | 중앙값 / p95 / 최대 (ms) |
| --- | ---: | ---: | --- | --- |
| attach PTY | 4,915,200 | 2,224,762 | 로컬 오류 없음 | 12.761 / 18.353 / 43.251 |
| `pane.send_text` | 4,915,200 | 4,210,688 | 1,029번째 요청부터 `pane_send_failed: no available capacity`, 총 172회 | 2.079 / 2.923 / 103.590 |

`send_text`는 성공으로 응답한 1,028건을 모두 전달했다. 1,029번째라는 수치는 바이트 수가 아니라 합성 부하에서 관측된 요청 순서다. herdr 0.9.5의 Unix 액터는 데이터 큐에 최대 1,024개 명령을 보관하고, 쓰기 게이트 또는 큐가 닫혔거나 큐가 가득 차면 `pane_send_failed`로 실패를 반환한다. Attach는 이 부하에서 로컬 PTY 쓰기가 3초 한도에 닿지 않았어도 제출 바이트의 일부만 pane에 전달했다. 두 경로 모두 일반 사용에서 손실이 나타나는 부하의 경계는 이 합성 시험만으로 알 수 없다.

**권고:** 이번에는 제품 입력 경로를 바꾸지 않는다. `pane.send_text`는 순서를 개선하는 후보지만 paste 모드를 우회하며 큐 포화가 입력 오류로 드러난다. 전환하기 전에 herdr에서 하나의 모드 인식 입력 경로로 바이트와 논리 키를 정렬하거나 pane 도착 확인을 지원할 수 있는지 검토한다.

## 웹 게이트웨이 전환 전 추가 측정

`python3 spike/herdr_input_order.py --modes > spike/output/herdr-input-modes.json`으로 108개 항목을 비교했다. 격리된 herdr 0.9.5의 80×24 attach에서 raw Python pane이 받은 바이트와 `pane.get`이 반환한 하단 기준 스크롤 오프셋을 비교했다. PC의 기본 세션이나 pi는 사용하지 않았다. `CSI`는 `ESC [`이고, `SS3`는 `ESC O`다.

| 입력과 모드 | attach와 `pane.send_text` 비교 |
| --- | --- |
| 수식키 없는 PgUp·PgDn, 기본 화면 | attach는 pane에 바이트를 쓰지 않고 스크롤했다(PgUp 0→23줄, PgDn 35→12줄). `send_text`는 바이트를 전달하고 위치를 유지했다. |
| 수식키 없는 PgUp·PgDn, 대체 화면 | 두 경로 모두 CSI 원본을 전달했다. |
| Shift·Alt·Ctrl·Shift+Alt+Ctrl을 붙인 PgUp·PgDn·Home·End, 기본·대체 화면 | 두 경로 모두 CSI 원본을 전달했다. 수식키 없는 Home·End도 같았다. |
| DECCKM 켜짐·꺼짐, 상하좌우 방향키와 Home·End | 두 경로 모두 전달받은 CSI 또는 SS3 바이트를 그대로 넘겼다. 원시 입력을 pane 모드에 맞춰 다시 인코딩하지 않았다. |
| SGR 휠·클릭, 마우스 모드 켜짐, 기본·대체 화면 | 이 시험의 SGR 좌표·인코딩은 같았다. X10 입력은 attach만 pane의 SGR 형식으로 변환했다. |
| SGR·X10 휠, 마우스 모드 꺼짐 | attach는 기본 화면에서 3줄을 스크롤했고, 대체 화면에서 방향키(`CSI A`/`CSI B`)로 바꿨다. `send_text`는 마우스 보고 바이트를 그대로 넘겼다. |
| SGR·X10 클릭, 마우스 모드 꺼짐 | attach는 클릭을 pane에 전달하지 않았다. `send_text`는 보고 바이트를 그대로 넘겼다. |
| `CSI I`·`CSI O` 포커스 이벤트, 포커스 보고 모드 켜짐·꺼짐 | 두 경로 모두 원본을 전달했다. |
| Kitty 키보드 | Shift+Enter(`CSI 13;2u`), 방향키 release는 같았다. 수식키 없는 `CSI 5;1:1~`·`:2~`는 attach만 스크롤했고 `:3~` release는 attach만 무시했다. 이 시험의 `CSI 57354;1u`는 두 경로가 그대로 전달했다. |
| 한글 조합 결과(NFC·NFD), 이모지, NUL·Ctrl+C·Ctrl+D·Tab·CR·LF·DEL, 일반·Kitty | 두 경로 모두 원본을 전달했다. Ctrl+B 단독은 예외다. attach는 자체 접두키로 들고 있다가 다음 raw 입력에 따라 처리했으며, `send_text`는 `02`를 즉시 전달했다. 브라우저의 실제 Ctrl+B 키 조합은 이미 `send_keys` 경로다. |
| 18줄 위에서 일반 문자 입력 | attach는 0줄로 돌아갔고 `send_text`는 18줄에 머물렀다. `pane.scroll{offset_from_bottom:0}` 뒤 `send_text`는 attach와 같았다. |
| 18줄 위에서 붙여넣기, bracketed 모드 켜짐·꺼짐 | `pane.scroll(0)` 뒤 wrapper를 제거해 `send_input`으로 보내면 두 모드에서 attach와 바이트 및 스크롤 위치가 같았다. `send_text`는 wrapper와 18줄 오프셋을 그대로 유지했다. |

입력 경로별로 한 글자씩 120회를 보냈다. 수치는 호출 시작(연속 요청) 또는 예정 입력 시각(40·80자/s)부터 PTY 로컬 쓰기 완료 또는 소켓 응답까지의 중앙값 / p95(ms)다. 소켓 요청마다 새 Unix 소켓에 연결했다. 페이스를 맞춘 시험의 수치에는 호출 시작 전에 생긴 스케줄링 지연도 포함된다. 각 시험에서 pane은 바이트 120개를 순서대로 받았다. 브라우저·네트워크 왕복 시간은 포함하지 않았고, PTY 로컬 쓰기 완료는 pane의 입력 수락이 아니다.

| 경로 | 연속 요청 | 40자/s | 80자/s |
| --- | ---: | ---: | ---: |
| attach PTY 로컬 쓰기 | 0.006 / 0.018 | 0.100 / 0.176 | 0.077 / 0.100 |
| `pane.send_text` RPC | 0.149 / 0.201 | 0.526 / 0.687 | 0.476 / 0.758 |
| `pane.scroll(0)` 후 `pane.send_text` RPC | 0.316 / 0.599 | 1.423 / 1.787 | 0.830 / 1.348 |

기존 포화 시험의 권고와 달리, 이번 측정에서는 attach의 스크롤 복귀와 붙여넣기 모드를 소켓 API로 재현할 수 있었다. PgUp·PgDn과 마우스처럼 attach가 별도로 해석하는 입력에는 기존 경로가 필요하다.
