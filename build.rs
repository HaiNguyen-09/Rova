fn main() {
    // application icon (resource id 1 is what the window and taskbar use)
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/rova.rc");
        println!("cargo:rerun-if-changed=assets/rova.ico");
        let _ = embed_resource::compile("assets/rova.rc", embed_resource::NONE);
    }
}
