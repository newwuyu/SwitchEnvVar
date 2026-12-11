fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set("ProductName", "SwitchEnvVar")
            .set_icon("app.ico")
            .compile()
            .expect("failed to embed the SwitchEnvVar icon resource");
    }
}
