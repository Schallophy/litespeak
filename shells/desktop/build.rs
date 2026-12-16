use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() {
    // Both shells use the same offline artwork. Prefer the PNGs provided for
    // badges whose SVGs needed a raster fallback on Android.
    let source = "../android/badges";
    println!("cargo:rerun-if-changed={source}");
    let mut badges = BTreeMap::new();
    for (dir, extension) in [(source, "svg"), ("../android/badges/raster", "png")] {
        for entry in fs::read_dir(dir).expect("read badge directory") {
            let path = entry.expect("read badge entry").path();
            if path.extension().and_then(|ext| ext.to_str()) == Some(extension) {
                let uuid = path.file_stem().unwrap().to_str().unwrap().to_owned();
                badges.insert(uuid, path);
            }
        }
    }

    let mut table = String::from("pub(crate) static BADGES: &[(&str, &[u8])] = &[\n");
    for (uuid, path) in badges {
        let asset = format!("badges/{uuid}");
        let source = format!("/{}", path.display()).replace('\\', "/");
        table.push_str(&format!(
            "    ({asset:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {source:?}))),\n",
        ));
    }
    table.push_str("];\n");

    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    fs::write(output.join("badges.rs"), table).expect("write embedded badge table");
}
