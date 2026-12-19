//! Garante que `admin-ui/dist` exista para o rust-embed compilar mesmo sem o build do
//! frontend (no Docker o Vite roda antes; localmente: `cd admin-ui && npm run build`).
fn main() {
    let dist = std::path::Path::new("admin-ui/dist");
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(dist).expect("criar admin-ui/dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>Kobbo Search Admin</title>\
             <p style=\"font-family:system-ui;padding:2rem\">O admin não foi compilado. \
             Rode <code>npm run build</code> em <code>admin-ui/</code>.</p>",
        )
        .expect("escrever index.html provisório");
    }
    println!("cargo:rerun-if-changed=admin-ui/dist");
}
