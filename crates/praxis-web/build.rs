fn main() {
    let dist = "../../web/dist";
    std::fs::create_dir_all(dist).expect("create web/dist for rust-embed");
    if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
        println!("cargo:rerun-if-changed={dist}");
    }
}
