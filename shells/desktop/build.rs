use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

fn main() {
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    build_badges(&output);
    build_group_icons(&output);
    build_notification_audio(&output);
}

fn build_notification_audio(output: &Path) {
    let source = "assets/notifications";
    println!("cargo:rerun-if-changed={source}");
    let mut clips = BTreeMap::new();
    for entry in fs::read_dir(source).expect("read notification audio directory") {
        let path = entry.expect("read notification audio entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("pcm") {
            clips.insert(path.file_stem().unwrap().to_str().unwrap().to_owned(), path);
        }
    }
    let mut table = String::from("static CLIPS: &[(&str, &[u8])] = &[\n");
    for (name, path) in clips {
        let source = format!("/{}", path.display()).replace('\\', "/");
        table.push_str(&format!(
            "    ({name:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {source:?}))),\n",
        ));
    }
    table.push_str("];\n");
    fs::write(output.join("notification_audio.rs"), table).expect("write notification audio table");
}

fn build_badges(output: &Path) {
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

    fs::write(output.join("badges.rs"), table).expect("write embedded badge table");
}

fn build_group_icons(output: &Path) {
    let pack = "../icons/teamspeak-dark/dark.ts3_iconpack";
    println!("cargo:rerun-if-changed={pack}");
    let mut archive =
        zip::ZipArchive::new(fs::File::open(pack).expect("open TeamSpeak dark icon pack"))
            .expect("read TeamSpeak dark icon pack");
    let mut table = String::from("pub(crate) static GROUP_ICONS: &[(i64, &str, &[u8])] = &[\n");
    for id in [100, 200, 300, 500, 600] {
        let file = format!("group_{id}.svg");
        let entry = format!("gfx/dark/{file}");
        let mut svg = archive
            .by_name(&entry)
            .unwrap_or_else(|error| panic!("{entry}: {error}"));
        let mut destination =
            fs::File::create(output.join(&file)).expect("create embedded group icon");
        io::copy(&mut svg, &mut destination).expect("extract embedded group icon");
        table.push_str(&format!(
            "    ({id}, \"group-icons/{file}\", include_bytes!({file:?})),\n",
        ));
    }
    table.push_str("];\n");
    fs::write(output.join("group_icons.rs"), table).expect("write embedded group icon table");
}
