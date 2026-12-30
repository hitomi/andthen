fn main() {
    // Bundle each script as-is. Its exports define its settings and presets.
    println!("cargo:rerun-if-changed=src/actions");
    let mut files: Vec<_> = std::fs::read_dir("src/actions")
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "js"))
        .collect();
    files.sort();
    let mut scripts = String::from("&[");
    for file in files {
        let name = file.file_stem().unwrap().to_str().unwrap();
        scripts.push_str(&format!(
            "({name:?}, include_str!({:?})),",
            file.canonicalize().unwrap()
        ));
    }
    scripts.push(']');
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("scripts.rs"), scripts).unwrap();

    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=platform/windows");
    embed_resource::compile(
        "platform/windows/app.rc",
        embed_resource::ParamsIncludeDirs(["platform/windows"]),
    )
    .manifest_required()
    .unwrap();
}
