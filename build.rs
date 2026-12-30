//! Gives the app for Windows its icon and its name. On other systems, both are outside of the program.

fn main() {
    println!("cargo:rerun-if-changed=packaging/PingPong.rc");
    println!("cargo:rerun-if-changed=packaging/PingPong.ico");
    let number = |name: &str| std::env::var(name).unwrap();
    let version =
        ["MAJOR", "MINOR", "PATCH"].map(|part| number(&format!("CARGO_PKG_VERSION_{part}")));
    let macros = [
        format!("NUMBERS={},0", version.join(",")),
        format!("VERSION=\"{}\"", version.join(".")),
    ];
    embed_resource::compile("packaging/PingPong.rc", macros)
        .manifest_optional()
        .unwrap();
}
