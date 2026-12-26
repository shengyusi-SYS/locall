fn main() {
    #[cfg(windows)]
    {
        const ICON: &str = "../../packaging/windows/locall.ico";
        println!("cargo:rerun-if-changed={ICON}");
        winres::WindowsResource::new()
            .set_icon(ICON)
            .compile()
            .expect("embed Locall application icon");
    }
}
