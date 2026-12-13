fn main() {
    let bs = "../third_party/bestsource/src";
    let p2p = "../third_party/libp2p";
    for path in [bs, p2p, "src/bridge.cpp"] {
        println!("cargo:rerun-if-changed={path}");
        assert!(
            std::path::Path::new(path).exists(),
            "Missing {path}. Run git submodule update --init"
        );
    }

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include(bs)
        .include(p2p)
        .warnings(false)
        .file("src/bridge.cpp");
    for name in ["videosource", "bsshared", "gpuhash"] {
        build.file(format!("{bs}/{name}.cpp"));
    }
    for name in ["p2p_api", "v210"] {
        build.file(format!("{p2p}/{name}.cpp"));
    }

    let libs = [
        ("libavformat", "63.1"),
        ("libavcodec", "63.1"),
        ("libswscale", "10"),
        ("libavutil", "61.1"),
        ("libxxhash", "0.8"),
    ];
    for (name, version) in libs {
        let lib = pkg_config::Config::new()
            .cargo_metadata(false)
            .atleast_version(version)
            .probe(name)
            .unwrap_or_else(|e| panic!("{e}"));
        build.includes(lib.include_paths);
    }
    build.compile("bestsource");
    // Emit dependencies after the static archive for order-sensitive linkers.
    for (name, _) in libs {
        pkg_config::probe_library(name).unwrap();
    }
}
