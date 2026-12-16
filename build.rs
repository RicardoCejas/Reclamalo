fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=assets/logo.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/logo.ico");
        if let Err(err) = res.compile() {
            println!("cargo:warning=No se pudo incrustar el icono de Windows: {err}");
        }
    }
}
