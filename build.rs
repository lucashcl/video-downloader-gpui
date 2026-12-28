#[cfg(windows)]
fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/windows/video-downloader.ico");

    if std::env::var_os("CARGO_CFG_TARGET_OS").as_deref() != Some(std::ffi::OsStr::new("windows")) {
        return Ok(());
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("packaging/windows/video-downloader.ico");
    res.set("ProductName", "Video Downloader");
    res.set(
        "FileDescription",
        "Video Downloader — baixe vídeos e extraia áudio com yt-dlp e ffmpeg",
    );
    res.set("OriginalFilename", "videodownloader-desktop.exe");
    res.set("InternalName", "videodownloader-desktop");
    res.compile()
}

#[cfg(not(windows))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
