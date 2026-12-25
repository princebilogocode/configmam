fn main() {
    println!("cargo:rerun-if-changed=assets/configmam.ico");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("assets/configmam.ico")
        .set("ProductName", "configmam")
        .set("FileDescription", "configmam")
        .set("OriginalFilename", "configmam.exe")
        .set_language(0x040C);
    r.compile().expect("ressources Windows");
}
