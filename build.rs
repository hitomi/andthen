fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=platform/windows");
    embed_resource::compile(
        "platform/windows/app.rc",
        embed_resource::ParamsIncludeDirs(["platform/windows"]),
    )
    .manifest_required()
    .unwrap();
}
