fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Rune builds in a mirror with the Cargo target outside it. dx 0.7.10
    // can then pass a cached zero-byte archive on relaunch. lld accepts
    // that input while mold rejects it. Keep normal builds on mold.
    if cfg!(feature = "hot") && std::env::var("TARGET").as_deref() == Ok("x86_64-unknown-linux-gnu")
    {
        println!("cargo:rustc-link-arg=-fuse-ld=lld");
    }
}
