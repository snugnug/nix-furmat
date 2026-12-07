use std::path::PathBuf;

#[test]
fn test_valid_editorconfig() {
    let directory: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // let props = ec4rs::properties_of("./")
    dbg!(directory);
}
