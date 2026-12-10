// The module is loaded by Simoder's native host: no DllMain (initialization runs in Query/Prepare/Admit), no CRT,
// kernel32 imports only (Simoder `docs/architecture/native-module-boundary.md`, "qualified alpha profile").
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for arg in ["/NOENTRY", "/NODEFAULTLIB", "/MANIFEST:NO", "/SAFESEH:NO", "kernel32.lib"] {
            println!("cargo:rustc-link-arg-cdylib={arg}");
        }
    }
}
