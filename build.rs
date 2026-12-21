fn main() {
    println!("cargo:rerun-if-changed=assets/bettertab.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/bettertab.ico")
        .set("FileDescription", "BetterTab")
        .set("ProductName", "BetterTab")
        .compile()
        .expect("embedding the icon needs rc.exe from the Windows SDK");
}
