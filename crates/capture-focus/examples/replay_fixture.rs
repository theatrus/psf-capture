//! Write the CI reference scenes in a new directory for offline replay.
#[path = "../tests/corpus/mod.rs"]
mod corpus;
fn main() {
    let folder =
        std::path::PathBuf::from(std::env::args_os().nth(1).expect("Choose a new directory"));
    std::fs::create_dir(&folder).expect("Choose a new directory");
    for name in ["sweep", "sparse", "uneven", "surface"] {
        corpus::record(&folder.join(name), name);
    }
}
