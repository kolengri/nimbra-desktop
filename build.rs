use std::{env, fs, path::Path, process::Command};

fn watch(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("read portal sources") {
            watch(&entry.expect("portal source").path());
        }
    }
}

fn main() {
    for name in ["NIMBRA_SUPABASE_URL", "NIMBRA_SUPABASE_PUBLISHABLE_KEY"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let portal = Path::new("portal");
    for asset in [
        "assets/app-icon.png",
        "assets/fonts/Geist-Regular.ttf",
        "assets/fonts/InstrumentSerif-Regular.ttf",
    ] {
        watch(Path::new(asset));
    }
    for entry in fs::read_dir(portal).expect("read portal sources") {
        let path = entry.expect("portal source").path();
        if !matches!(
            path.file_name().and_then(|v| v.to_str()),
            Some("node_modules" | "dist")
        ) {
            watch(&path);
        }
    }
    let status = Command::new("node")
        .args(["portal/build.mjs", "--cargo"])
        .env("NIMBRA_PORTAL_OUT_DIR", env::var_os("OUT_DIR").unwrap())
        .status()
        .expect("install Node.js to build the device workspace");
    assert!(
        status.success(),
        "Portal build failed. Run npm ci --prefix portal and check the build output."
    );
}
