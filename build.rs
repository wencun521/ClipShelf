//! 把品牌图标写进 exe 的资源段，资源管理器与任务栏才显示应用图标。
//! 图标由 `docs/brand/tools/export-icons.ps1` 生成，改动后重新构建即可。

fn main() {
    println!("cargo:rerun-if-changed=docs/brand/assets/app.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    tauri_winres::WindowsResource::new()
        .set_icon("docs/brand/assets/app.ico")
        .compile()
        .expect("嵌入 app.ico 失败：需要 Windows SDK 的 rc.exe");
}
