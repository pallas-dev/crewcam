crewcam
=======

SOOP 합방 방송인들의 얼굴만 잘라 OBS에 한 화면으로 보내는 오버레이.
https://github.com/pallas-dev/crewcam

다른 방송인의 영상을 송출하는 도구입니다. 상대 방송인의 동의를 받고,
SOOP 이용약관과 초상권·저작권을 지켜서 사용하세요.


필요한 것
---------

- Windows 10 / Windows 11 (64비트, 최신 업데이트 권장)
- SOOP Live(그리드 런처) 설치. 꺼져 있으면 crewcam이 알아서 실행합니다.
- OBS Studio + Spout2 플러그인 (obs-spout2-plugin)
- H.264 하드웨어 디코딩이 되는 그래픽카드 (없으면 CPU로 대체)

설치는 필요 없습니다. 압축을 풀고 crewcam.exe를 실행하세요.
설정은 %APPDATA%\crewcam\state.json 에 저장됩니다. 지우면 초기화됩니다.


사용법
------

1. 왼쪽 「+ 추가」에서 방송국 주소(https://ch.sooplive.co.kr/아이디)나
   아이디를 넣어 방송인을 추가합니다.
2. 오른쪽에서 배치·모양·슬롯 비율·이름 표시를, 미리보기 아래에서
   슬롯 크기·간격을 고릅니다.
3. 한 방송에 여러 명이 나오면 소스 줄의 얼굴 버튼으로 먼저 보여줄 얼굴이나
   구역을 고릅니다. 버추얼 방송은 「얼굴 종류」를 버추얼로 바꾸거나,
   구역을 그리고 「구역 그대로 보여주기」를 켭니다.
4. 위쪽 「시작」을 누르면 OBS로 송출합니다.
5. OBS: 소스 추가 → Spout2 Capture → 송출자 crewcam-main 선택,
   Composite mode를 Default로 바꿉니다(Opaque면 배경이 검게 나옴).
   자세한 순서는 오른쪽 아래 「연동하기」에 있습니다.


문제가 생기면
-------------

- 「Windows의 PC 보호」 창이 뜨면 「추가 정보」 → 「실행」을 누릅니다.
  (코드 서명이 안 된 실행 파일이라 나오는 경고입니다.)
- 스마트 앱 컨트롤이 켜져 있으면 실행이 막힐 수 있습니다.
- 방송이 안 보이면 SOOP Live가 설치돼 있는지, 그 방송이 LIVE인지 확인하세요.


라이선스
--------

crewcam은 MIT 또는 Apache-2.0 라이선스입니다(LICENSE-MIT, LICENSE-APACHE).
함께 들어 있는 오픈소스와 얼굴 인식 모델의 라이선스는
THIRD-PARTY-NOTICES.md 에 있습니다.
