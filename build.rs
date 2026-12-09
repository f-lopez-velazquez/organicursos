fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        if std::path::Path::new("assets/icons/icon.ico").exists() {
            res.set_icon("assets/icons/icon.ico");
        }
        res.set("ProductName", "OrganiCursos");
        res.set("FileDescription", "OrganiCursos - Biblioteca local y portable de cursos");
        let _ = res.compile();
    }
}
