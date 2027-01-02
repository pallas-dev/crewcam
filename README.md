# crewcam

합방·같이보기용 페이스캠 레이아웃 도구. SOOP 방송국 URL을 넣으면 그 방송을 원본 화질(1080p)로 받아 방송인 얼굴을 따라가며 잘라내고, 여러 명을 한 레이아웃(사각형·원형 슬롯, 이름 표시)으로 묶어 OBS·프릭샷에 투명 배경 소스 하나로 내보냅니다.

> 다른 방송인의 영상을 송출하는 도구입니다. **상대 방송인의 동의**를 받고, SOOP 이용약관과 초상권·저작권을 지켜서 사용하세요.

## 설치

[Releases](https://github.com/pallas-dev/crewcam/releases)에서 `crewcam-<버전>-windows-x64-setup.exe`를 받아 실행합니다. 관리자 권한 없이 내 계정에만 설치되고(`%LOCALAPPDATA%\Programs\crewcam`), 시작 메뉴에 생기며, 「설정 → 앱」에서 제거할 수 있습니다. 새 버전이 나오면 crewcam을 켤 때 「새 버전이 나왔어요」 창이 떠서 「업데이트」 한 번으로 받아 설치하고 다시 켜집니다(GitHub Releases의 설치 파일을 SHA-256으로 확인한 뒤 실행). 설정은 유지됩니다. 설치 없이 쓰려면 `crewcam-<버전>-windows-x64.zip`을 풀어 `crewcam.exe`를 실행하세요.

- Windows 10 / 11 (64비트)
- [SOOP Live](https://www.sooplive.co.kr) 설치 (그리드 런처로 방송을 받습니다. 꺼져 있으면 자동 실행)
- OBS Studio + [Spout2 플러그인](https://github.com/Off-World-Live/obs-spout2-plugin/releases), 또는 플러그인 없이 브라우저 소스

코드 서명이 없어서 처음 실행할 때 「Windows의 PC 보호」가 뜰 수 있습니다. 「추가 정보」 → 「실행」을 누르세요. 사용 순서는 설치 폴더(또는 zip) 안 `README.txt`와 앱 위쪽 「연동하기」에 있습니다.

## 상태

Phase 0 진행 중. 지금 동작하는 것:

- 레이아웃 엔진 (`crates/layout`): 하단/상단 바, 좌/우 열, 네 모서리, 그리드 배치, 슬롯 크기(자동 또는 직접)·간격, 슬롯 비율, 자동 줄바꿈·축소, 정렬(수동/A→Z/Z→A/추가순/LIVE 우선), 드래그 이동·교환
- SOOP 연동 (`crates/source-soop`): URL/아이디 파싱, 방송 상태·닉네임·해상도·화질 목록 조회
- **그리드 수신** (`grid`, `media`): SOOP 그리드 에이전트로 1080p60 H.264 원본 수신. 1440p 방송은 1080p 화질을 자동으로 고르고, 여러 채널 동시 수신 지원 (5채널 확인)
- **GPU 디코딩** (`crates/decode`): Media Foundation H.264 + D3D11(DXVA) 하드웨어 디코딩, 미리보기용 축소 BGRA 변환. GPU가 안 되면 소프트웨어로 대체. 해독기가 감당 못 할 만큼 많이 받으면(RTX 3070에서 1080p60 약 14명) 넘치는 방송을 같은 화질 그대로 CPU가 맡고(스레드 수의 1/4까지, `load`), 1.5초 넘게 밀린 방송은 가장 최근 키프레임으로 건너뜀(`incoming`)
- **얼굴 맞춤** (`crates/face`): YuNet 얼굴 감지(OpenCV Zoo, MIT, 230KB 모델 내장)를 Windows 내장 ONNX 런타임(WinML)으로 실행. 추가 DLL·모델 다운로드 없음. 한 사람을 골라 따라가며 흔들림 없이(데드존 + 부드러운 이동) 슬롯 비율에 맞춰 상반신으로 자르고, 얼굴이 몇 초 동안 없으면 그 슬롯을 출력에서 숨기거나(자리는 그대로) 검은 화면이나 고른 그림으로 내보냄(설정에서 선택). 얼굴이 다시 보이면 바로 돌아옴. WinML을 못 쓰면 Windows 내장 FaceDetector로 대체
- **버추얼 얼굴** (`anime`): 방송마다 「얼굴 종류」를 사람 / 버추얼 / 둘 다 중에서 고름(미리보기에서 그 사람을 누르면 나옴, 기본은 둘 다). 「사람」은 실제 사람만, 「버추얼」은 그림체 얼굴만 따라가고, 「둘 다」는 사람이 먼저, 없으면 버추얼. 두 모델 모두 서로의 얼굴에도 반응하므로, 얼굴을 가까이에서 몇 번 더 보고 두 모델의 점수와 피부·선의 질감으로 가름(`sort`). 버추얼은 deepghs `face_detect_v1.4_n`(MIT, 12MB 내장, YOLOv8 계열)을 WinML로 실행. 무거운 모델이라 화면 전체는 1~2초에 한 번만 훑고, 그 사이에는 따라가는 얼굴 둘레만 봄. 여러 명 중 한 명만 보이려면 우선 구역을 씀
- **Spout2 출력** (`crates/output`): 모든 슬롯의 얼굴 크롭을 GPU에서 1920×1080 투명 캔버스 하나로 합성해 Spout2 송출자 `crewcam-main`으로 60fps 고정 송출(화면이 바뀌지 않는 프레임도 다시 보내 받는 쪽에 늘 60fps). 프레임이 고르지 않게 도착해도 끊기지 않도록 0.2초 지터 버퍼를 두고(늦게 도착하는 방송은 최대 0.8초까지 자동으로 늘림) pts 간격대로 내보냄(OBS 화면은 그만큼 늦음). 디코딩된 프레임을 CPU로 내리지 않음. 작은 얼굴을 슬롯 크기로 키울 때는 Catmull-Rom bicubic으로, 줄일 때는 박스 필터로 그려 선명도를 지킴. 원본보다 1.5배 넘게 키우는 슬롯은 아래쪽 줄에 「N배 확대」로 알려 줌(슬롯이나 얼굴 크기를 줄이면 선명해짐). AMD CAS 방식의 대비 적응형 샤프닝을 밝기에만 걸어 키운 웹캠의 흐림을 보정. OBS에서 「Spout2 Capture」로 받음. 「시작」/「중지」로 켜고 끄며, 끄거나 종료하면 송출자 목록에서 바로 빠짐. 슬롯은 사각형/원형(가장자리 안티에일리어싱), 방송인 이름은 직접 그려 넣음(Direct2D/DirectWrite). 투명 배경이 OBS에 그대로 보이려면 Spout2 Capture의 **Composite mode를 Default**로 바꿔야 함(기본값 Opaque는 배경이 검게 나옴)
- **브라우저 소스** (`crates/browser`): 같은 캔버스를 `http://127.0.0.1:18520/`에서 브라우저(웹) 소스로도 받음(1920×1080, 60fps, 투명 배경, 플러그인 불필요). 페이지가 열려 있을 때만 그래픽카드로 H.264 인코딩하며, 색과 투명도를 위아래로 붙여 보내고 페이지(WebCodecs·WebGL)가 다시 합침. 이 PC에서만 접속되고 다른 웹사이트는 읽지 못함. 포트를 이미 쓰고 있으면 18529까지 차례로 씀(주소는 「연동하기」에 표시). H.264 하드웨어 인코더가 필요하고, WebCodecs가 없는 오래된 브라우저 소스에서는 안내 문구만 나옴
- **SOOP 런처 자동 실행**: 그리드 런처(`SOOPLiveLauncher.exe`)가 꺼져 있으면 레지스트리(시작프로그램·설치 정보·`sooplive://`)와 기본 설치 경로에서 찾아 자동으로 실행. `CREWCAM_SOOP_LAUNCHER`로 경로 지정 가능. 처음 켤 때 SOOP Live가 설치돼 있으면 꺼져 있어도 바로 실행하고, 설치가 안 돼 있으면 「SOOP Live 설치가 필요해요」 창을 띄워 SOOP 홈페이지 열기·다시 확인을 안내
- GPUI 에디터 (`crates/app`):
  - **미리보기가 곧 편집 화면**: 창 대부분이 미리보기이고, 바꾸고 싶은 것을 누르면 바로 옆에 짧은 설정 창이 뜸. 슬롯을 누르면 그 사람 설정(닉네임, 얼굴 종류, 따라갈 얼굴, 숨기기·삭제), 이름을 누르면 이름 모양. 슬롯을 끌어 다른 슬롯에 놓으면 자리가 바뀜. 휠은 슬롯 크기, Ctrl+휠은 얼굴 크기이고 지금 값은 오른쪽 아래에 보임. 위쪽 도구(배치·이름·프레임·얼굴·디스코드 연동)는 모두에게 적용됨. Esc나 빈 곳을 누르면 닫힘
  - **처음 쓸 때**: 방송인이 없으면 미리보기 자리에 주소를 넣는 칸과 세 단계 안내가 나옴. 처음 켜면 창 곳곳을 짚어 주는 사용법이 뜨고(× 나 Esc로 닫음), 오른쪽 위 「?」로 언제든 다시 봄
  - **아래쪽 방송인 줄**: 모두가 나가는 순서대로 보임. 끌어서 순서를 바꾸고, 누르면 설정이 뜸. 방송 중이 아니면 OFF, 숨겼으면 눈 표시, 로그인 필요·조회 실패·재연결 중처럼 문제가 있으면 경고 표시(올려 두면 이유). 오른쪽 버튼에서 정렬(직접·방송 중 먼저·추가한 순서·이름)과 새로고침
  - 아래쪽 「추가」 → 「방송인 추가」 창에서 방송국 URL이나 아이디 입력(한글 IME 지원, Enter로 여러 명 연속 추가, 추가한 방송인과 상태를 창에 표시) → 실제 SOOP 조회 → 소스 추가, 30초마다 LIVE 상태 갱신. 방송 중이 아닌 소스는 출력에서 항상 빠지고 나머지가 자리를 채움
  - 슬롯이나 방송인 줄의 이름을 눌러 닉네임 변경(Enter나 다른 곳을 누르면 저장, 이름표에 그대로 나감, SOOP 갱신이 덮어쓰지 않음. 비우면 SOOP 닉네임으로 돌아감)
  - 「배치」: 3×3 위치(네 모서리·상단·하단·좌측·우측, 가운데는 그리드), 방향(가로/세로), 모양(사각형/원형), 비율(원형은 1:1만), 슬롯 크기(자동 또는 −·+·숫자 입력), 간격(X·Y 따로, 자동 또는 직접). 넣을 수 있는 최대값은 지금 인원으로 화면을 벗어나지 않는 실제 한계이고, 간격 「자동」은 슬롯 크기를 먼저 정한 뒤 남는 자리만큼 가장 넓게 벌림. 「자동」은 방송인 수에 맞춰 한 줄에 들어가는 가장 큰 크기(가장자리에서 300px 이내, 모서리는 절반 너비)를 고름. 「최대 인원」은 가로·세로로 몇 명까지 세울지이고, 기본은 둘 다 자동. 출력은 항상 가로 1920×1080
  - 이름은 「배치」와 같은 3×3 위치에서 고르고, 안쪽/바깥쪽·가로형/세로형(글자를 한 자씩 아래로)·간격(X·Y 따로)·폰트(설치된 폰트 검색)와 크기(px, 「자동」은 가장 긴 이름이 안 잘리는 가장 큰 크기이되 슬롯 높이의 16%까지), 글자 색·테두리 색(기본색 + 컬러 피커, 테두리는 「없음」이 기본), 굵게 켜기/끄기를 고름. 바깥쪽 모서리에서는 가로형은 위아래, 세로형은 옆에 놓임. 바깥쪽이면 이름 칸만큼 영상과 옆 슬롯이 밀려남
  - 「프레임」: 기본 프레임 13가지(화이트·네온·구름·골드·캔디·별밤·픽셀과, 이름 칸이 있는 그림인 벚꽃·벚꽃 리본·노란 오리·네온 회로·달과 별·나무와 잎, `crates/art`)와 「+」로 넣은 PNG 가운데 골라 슬롯마다 씌움. 앞의 7가지는 슬롯 모양·비율에 맞춰 그때그때 그려서 늘어나지 않고 영상만 감쌈. 뒤의 6가지는 이미지 AI로 그린 그림(`crates/art/assets`)으로, 고르면 모양·비율과 이름 위치·색·크기가 그 그림에 맞게 바뀜(벚꽃·벚꽃 리본은 이름 위치별 그림 가운데 지금 설정과 가장 가까운 것). 넣은 PNG는 설정 폴더의 `frames`에 복사해 두고 계속 골라 쓸 수 있으며, 그림의 ×로 지움. 넣은 PNG에 이름 칸이 그려져 있으면 그린 비율을 지키면서 그 칸에 이름을 넣음. 이름은 영상 바로 옆에서 시작해, 간격을 늘리면 칸 끝에 닿는 데까지 밀려남. 얼굴은 프레임 장식에 가려지지 않는 자리에 맞춤. 슬롯이 200px보다 작거나 프레임과 비율이 안 맞으면 안내를 띄움. PNG의 빈 여백과 테두리 바깥으로 나온 영상은 자동으로 지움. 「AI 프롬프트 생성」은 컨셉만 적으면 지금 설정에 맞는 영어 프롬프트를 복사해 줌. 이름을 켜 두었으면 이름 위치와 글자 크기·색에 맞는 이름표까지 한 그림으로 부탁함. 얼굴이 없을 때 그림과 말할 때 효과에도 따로 있음
  - **실제 영상 미리보기**: LIVE 소스를 자동으로 받아 슬롯에 표시(약 30fps, 창을 숨기면 줄임). 헤더의 「시작」으로 수신과 Spout2 송출을 함께 시작하고 「중지」로 멈춤. 위쪽 「연동하기」에서 방송 프로그램(OBS·프릭샷 등)에서 Spout2나 브라우저 소스로 받는 단계별 안내를 봄. 끊기면 자동 재연결
  - **얼굴 맞춤 설정**: 얼굴 맞춤은 항상 켜져 있음. 위쪽 「얼굴」에서 얼굴 크기(50~200%, 기본 100%), 얼굴이 없을 때(숨기기/검은 화면/그림 15가지(그중 8가지는 「자리비움」 글자가 있는 화면: 네온·커튼·팻말·컬러 팝·만화·안내판·테이프·빈 의자)와 이미지 AI로 그린 낮잠 고양이·라떼/「+」로 넣은 PNG·JPG·WEBP). 얼굴이 없는 슬롯은 미리보기에 점선(숨김)이나 나가는 그림 그대로 표시
  - **다른 얼굴 무시**: 기본으로 켜져 있음. 따라가던 사람이 가려져도 영상풍선처럼 갑자기 뜬 얼굴로 넘어가지 않음(15초 넘게 떠 있으면 따라가다가, 원래 사람이 보이면 바로 돌아감). 합방에서 함께 나온 사람으로도 넘어가지 않음. 웹캠이 있을 만하지 않은 자리에 뜬 얼굴은 1분을 기다림. 누구인지 알아보는 것이 아니라 얼굴이 나오던 자리와 크기, 사람인지 버추얼인지로 구별하고, 화면 전체가 바뀌면(장면 전환) 새로 찾음. 처음에는 게임 방송 웹캠이 보통 있는 왼쪽 아래·오른쪽 아래를 먼저, 그다음 가운데의 큰 얼굴을 따라가고, 잘못 골랐으면 더 그럴듯한 얼굴이 계속 보일 때 옮겨 감
  - **우선 구역**: 한 방송에 여러 명이 나올 때 그 사람을 누르고 「따라갈 얼굴 고르기」 → 캡처 화면에서 따라갈 사람이 있는 곳을 상자로 끌어 그리거나 얼굴을 누르면(그 얼굴 둘레로 상반신 크기 구역) 그 안의 얼굴만 따라감(「다른 얼굴 무시」가 켜져 있어도 바로 바뀜). 구역 안에 여럿이면 종류보다 구역 가운데의 큰 얼굴이 먼저. 구역 안 얼굴은 파란 상자, 밖은 점선. 구역이 없으면 가장 큰 얼굴을 따라감. 구역은 원본 해상도로 잘라 최대 2배 키워 한 번 더 찾으므로 작은 얼굴도 잘 잡힘. 구역에 얼굴이 없으면 「얼굴이 없을 때」 설정대로 나감. 구역을 그린 뒤 「얼굴을 못 찾으면 구역 그대로 보여주기」를 켜면, 얼굴이 보일 때는 다른 슬롯과 같은 크기로 맞추고 안 보이는 동안에는 그 구역을 슬롯 모양에 맞춰 내보냄(얼굴 인식이 안 되는 아바타용)
  - **말할 때 움직임과 효과**(`crates/discord`): 같은 디스코드 음성 채널에서 누가 말하는지 받아, 말하는 사람의 슬롯을 움직이고 꾸밈. 「디스코드 연동」에서 연동한 뒤 움직임 하나(살짝 커지기·크게 강조·통통 튀기·두근두근·둥실둥실·좌우로 흔들·부르르 떨기·말랑말랑)와 효과를 고름. 효과는 12가지(테두리 빛·이중선·숨쉬는 빛·네온·모서리·아래 빛·도는 빛·파동, 그리고 작은 표식인 이퀄라이저·음파 배지·말풍선·점)와 그림 2가지(번개·하트), 「+」로 넣은 그림 가운데 여러 개를 함께 켤 수 있고, 12가지의 색은 기본색이나 컬러 피커로 고름. 넣은 그림은 설정 폴더의 `effects`에 복사해 두고, 검은 배경이면 빛만 남기고 투명하게 바꿈. 프레임을 씌웠으면 프레임 윤곽을 따라 빛남. 미리보기의 효과는 송출과 같은 셰이더로 그려 그대로 보임. 이름이 비슷하면 자동으로 연결하고, 안 맞으면 「설정」에서 직접 고름(못 찾은 사람은 연결 안 함). 이 PC의 디스코드 앱과 로컬 파이프(RPC)로만 주고받고 소리는 받지 않음. 디스코드가 이 권한(`rpc.voice.read`)을 일반 앱에 승인해 주지 않고 앱 ID를 공개 소스에 넣는 것도 막아서, 쓰는 사람이 [개발자 페이지](https://discord.com/developers/applications)에서 자기 앱을 만들고(Public Client 켜기, Redirects에 `http://localhost`) Client ID를 한 번 넣어야 함. 비밀키는 쓰지 않음(PKCE). 승인 토큰은 Windows 계정으로 암호화해(DPAPI) 설정 폴더의 `discord.token`에 저장
  - **트레이로 숨기기**: 창을 닫으면 「트레이로 숨기기 / 완전히 종료」를 매번 물어봄. 숨기면 창만 사라지고 수신·Spout2 송출은 계속되며, 작업 표시줄 알림 영역의 crewcam 아이콘을 누르거나 메뉴의 「열기」로 다시 엶(「종료」로 끝냄). crewcam을 한 번 더 실행하면 새로 뜨지 않고 이미 떠 있는 창을 보여 줌(설정 파일이 다르면 따로 뜸)
  - 라이트 / 다크 / 시스템 테마(오른쪽 위 ⋯) (토스 디자인 시스템 스타일: 토스 블루, 그레이 스케일, 둥근 카드)
  - 자체 제작 SVG 아이콘·로고 (`crates/app/assets`, 24px 그리드 아웃라인, 바이너리에 내장)
  - 소스·레이아웃·테마를 `%APPDATA%\crewcam\state.json`에 저장 (`CREWCAM_STATE`로 경로 변경 가능). 같은 PC에서 두 개를 띄울 때는 `CREWCAM_SPOUT_NAME`으로 송출자 이름을 바꿀 수 있음

출력은 Spout2와 브라우저 소스입니다(OBS·프릭샷 등). 계획은 [docs/PLAN.md](docs/PLAN.md).

```powershell
# SOOP 조회만 따로 시험하기
cargo run -p crewcam-source-soop --example lookup -- https://www.sooplive.com/station/<아이디>

# 그리드 수신 시험 (SOOP Live/그리드가 설치돼 있어야 함). 여러 채널 동시, H.264 저장
cargo run -p crewcam-source-soop --example grid_probe -- --secs 10 --out .\grid <아이디1> <아이디2>

# 프레임 도착 간격·지터 측정, 60Hz 출력에서 버려지는 프레임 시뮬레이션
cargo run -p crewcam-source-soop --example grid_probe -- --secs 45 --timing <아이디1> <아이디2>

# 수신 + GPU 디코딩 시험. 6초 받고 마지막 프레임을 PNG로 저장
cargo run -p crewcam-decode --example grid_decode -- <아이디> 6 .\frame.png

# 얼굴 감지 시험. 10초 받고 얼굴 표시한 전체 화면과 1:1 크롭을 PNG로 저장, 감지 시간 출력
cargo run -p crewcam-face --release --example face_probe -- <아이디> 10 . 1.0

# Spout2 시험: 테스트 패턴 송출 / crewcam-main 수신해서 fps 측정·PNG 저장
cargo run -p crewcam-output --example spout_pattern -- 30 circle   # 30초, 원형 슬롯 + 이름 (SPOUT_NAME=이름 으로 송출자 이름 변경)
cargo run -p crewcam-output --example spout_receive -- crewcam-main .\spout.png
```

디스코드 없이 말할 때 효과를 시험하려면 가짜 디스코드를 띄우고, 출력된 환경 변수 두 개를 설정한 뒤 디버그 빌드를 실행합니다.

```powershell
cargo run -p crewcam-discord --example fake_discord -- 이름1 이름2
```

## 개발 환경 (Windows)

- Rust stable (MSVC 툴체인), Visual Studio Build Tools 2022 (C++ 워크로드)
- Windows 11의 **스마트 앱 컨트롤이 켜져 있으면** 직접 빌드한 실행 파일과 `build.rs`가 차단됩니다. 꺼야 빌드할 수 있습니다.

```powershell
cargo run            # 에디터 실행
cargo test --workspace
```

배포 파일 만들기 (`cargo install cargo-about --locked --features cli`, 설치 파일은 Inno Setup 6 필요: `winget install --id JRSoftware.InnoSetup -e --scope user`):

```powershell
powershell -ExecutionPolicy Bypass -File packaging\package.ps1
# → dist\crewcam-<버전>-windows-x64-setup.exe, dist\crewcam-<버전>-windows-x64.zip (+ 각각 .sha256)
```

### 릴리스

GitHub Actions(`.github/workflows/release.yml`)가 Windows 러너에서 위 스크립트로 설치 파일과 zip을 만들어 GitHub Release에 올립니다.

1. 루트 `Cargo.toml`의 `workspace.package.version`을 올리고 커밋
2. 같은 버전으로 태그를 push: `git tag v0.1.0; git push origin main v0.1.0`
3. Actions의 「Release」가 끝나면 Releases에 `crewcam-<버전>-windows-x64-setup.exe`, zip, `.sha256`이 올라감(소개 글은 `packaging/release-notes.md`)

태그와 `Cargo.toml` 버전이 다르면 실패합니다. Actions 화면에서 「Run workflow」로 직접 돌리면 릴리스 없이 빌드만 하고 결과를 아티팩트로 남깁니다.

릴리스 빌드는 `windows_subsystem = "windows"`라 콘솔 창이 없습니다. 앱 아이콘은 `crates/app/assets/logo.svg`에서 만들며, 로고를 고치면 `cargo run --release --manifest-path tools/icon/Cargo.toml`로 `crewcam.ico`와 PNG를 다시 만듭니다. 버전은 루트 `Cargo.toml`의 `workspace.package.version`이 exe 버전 정보와 zip 이름에 함께 쓰입니다.

## 구조

```
crates/
  layout/       슬롯 배치 계산, 소스 정렬 (UI·플랫폼 무관, 단위 테스트)
  source-soop/  SOOP URL 파싱, 라이브 조회, 그리드 에이전트 수신, 프레임/H.264 파싱
  decode/       H.264 하드웨어 디코딩 (Media Foundation + D3D11), NV12 → BGRA 축소
  face/         얼굴 감지 (YuNet on WinML, 버추얼 얼굴 deepghs YOLO, Windows FaceDetector 대체), 얼굴 따라가기 크롭 계산
  discord/      디스코드 로컬 RPC로 누가 말하는지 받기, 이름으로 방송인 찾기
  art/          기본 프레임과 얼굴이 없을 때 그림
  output/       GPU 합성 (NV12 → RGB 셰이더, 크롭·배치), Spout2 송출자
  browser/      브라우저 소스 (투명도를 담은 H.264 하드웨어 인코딩, 내 PC 전용 웹 서버)
  app/          GPUI 에디터, 소스별 수신 스레드(ingest)
```

## 라이선스

Copyright (c) 2026 pallas

crewcam은 [GNU AGPL v3.0](LICENSE)(`AGPL-3.0-only`) 라이선스입니다. 누구나 쓰고 고치고 다시 배포할 수 있지만, 배포하거나 고친 것을 네트워크로 서비스할 때는 전체 소스 코드를 같은 라이선스로 공개해야 합니다. 어떤 보증도 없습니다. 버추얼 얼굴 모델이 AGPL-3.0인 Ultralytics YOLO로 학습된 것으로 보여 0.1.2부터 앱 전체를 이 라이선스로 맞췄습니다(0.1.1까지의 소스는 MIT 또는 Apache-2.0으로 공개했습니다).

의존 크레이트와 모델의 라이선스 전문은 [packaging/THIRD-PARTY-NOTICES.md](packaging/THIRD-PARTY-NOTICES.md)에 있습니다(`cargo about`으로 생성).

## 함께 배포하는 서드파티 자료

- `crates/face/models/face_detection_yunet_2023mar.onnx`: [YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), Copyright (c) 2020 Shiqi Yu, MIT License (`crates/face/models/LICENSE-yunet`)
- `crates/face/models/anime_face_detect_v1.4_n.onnx`: [deepghs/anime_face_detection](https://huggingface.co/deepghs/anime_face_detection) `face_detect_v1.4_n`, MIT License (`crates/face/models/LICENSE-anime-face`). Ultralytics YOLOv8로 학습된 것으로 보이며, Ultralytics는 그렇게 학습한 모델도 AGPL-3.0이라고 봄. [학습 데이터](https://huggingface.co/datasets/deepghs/anime_face_detection), [학습 코드](https://github.com/ultralytics/ultralytics)
