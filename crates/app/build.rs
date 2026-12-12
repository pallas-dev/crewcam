//! Puts the app icon and version details into crewcam.exe.
//!
//! The icon gets resource ID 1, which is what GPUI loads for the window and
//! taskbar; Explorer shows it for the file too. GPUI embeds its own manifest,
//! so none is added here.

fn main() {
    println!("cargo:rerun-if-changed=assets/crewcam.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/crewcam.ico")
        // Task Manager and the "open with" list show FileDescription.
        .set("FileDescription", "crewcam")
        .set("ProductName", "crewcam")
        .set("CompanyName", "pallas-dev")
        .set("LegalCopyright", "Copyright © 2026 pallas-dev")
        .set("OriginalFilename", "crewcam.exe")
        .set("InternalName", "crewcam")
        .set(
            "Comments",
            "SOOP 합방 방송인들의 얼굴만 잘라 방송 프로그램에 한 화면으로 보내는 오버레이",
        )
        // Korean (Korea).
        .set_language(0x0412);
    if let Err(e) = res.compile() {
        // A missing Windows SDK should not stop a build; the exe just has
        // the default icon then.
        println!("cargo:warning=crewcam: icon and version info not embedded: {e}");
    }
}
