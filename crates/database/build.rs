// `migrate!` reads this folder at compile time, and Cargo would not notice a new file in it.
fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
}
