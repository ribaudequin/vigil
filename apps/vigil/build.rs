fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../assets/logo/chosen/app-b-smooth/icon.ico");
    #[cfg(target_os = "windows")]
    {
        let icon = "../../assets/logo/chosen/app-b-smooth/icon.ico";
        let mut res = winresource::WindowsResource::new();
        res.set_icon(icon);
        if let Err(err) = res.compile() {
            println!("cargo::warning=Windows icon resource failed: {err}");
        }
    }
}
