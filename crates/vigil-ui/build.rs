fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../locales");
    match craft_i18n_build::Catalogs::new("vigil")
        .app_dir("../../locales")
        .write("craft_i18n.rs")
    {
        Ok(locales) => {
            for locale in &locales {
                for file in locale.files() {
                    println!("cargo::rerun-if-changed={}", file.display());
                }
            }
        }
        Err(err) => println!("cargo::error={err}"),
    }
}
