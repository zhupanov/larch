//! Compile the crate again when a rule file is added.
//!
//! `automod::dir!` lists `src/rules` while the compiler runs. Cargo tracks only
//! the files that existed then, so it would call an executable without the new
//! rule fresh.

fn main() {
    println!("cargo:rerun-if-changed=src/rules");
}
