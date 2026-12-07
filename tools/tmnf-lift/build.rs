// Compiles cpp/fvbridge.cpp (a C ABI over ForeverValidator's PhysicsSandbox)
// and links it with ForeverValidator's static libraries.
//
//   FV_DIR    ForeverValidator checkout (default /tmp/a07/src/ForeverValidator)
//   FV_BUILD  its CMake build dir with the .a files (default $FV_DIR/build/cpu;
//             configure with -DCMAKE_POSITION_INDEPENDENT_CODE=ON
//             -DFOREVERVALIDATOR_ENABLE_VULKAN=OFF)
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let fv = env::var("FV_DIR").unwrap_or_else(|_| {
        panic!("set FV_DIR to a ForeverValidator checkout built with CMake (see tools/tmnf-lift/README.md)")
    });
    let fv_build = env::var("FV_BUILD").unwrap_or_else(|_| format!("{fv}/build/cpu"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj = out.join("fvbridge.o");
    let lib = out.join("libfvbridge.a");
    let cxx = env::var("CXX").unwrap_or_else(|_| "g++".to_string());
    let status = Command::new(&cxx)
        .args(["-O2", "-ffp-contract=off", "-std=c++17", "-fPIC", "-Wall", "-Wextra", "-c"])
        .arg("cpp/fvbridge.cpp")
        .arg("-o")
        .arg(&obj)
        .arg(format!("-I{fv}/include"))
        .arg(format!("-I{fv}/src"))
        .status()
        .expect("running the C++ compiler");
    assert!(status.success(), "compiling cpp/fvbridge.cpp failed");
    let _ = std::fs::remove_file(&lib);
    let status = Command::new("ar").arg("rcs").arg(&lib).arg(&obj).status().expect("running ar");
    assert!(status.success(), "archiving libfvbridge.a failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={fv_build}");
    println!("cargo:rustc-link-lib=static=fvbridge");
    println!("cargo:rustc-link-lib=static=forevervalidator_native");
    println!("cargo:rustc-link-lib=static=forevervalidator_core");
    println!("cargo:rustc-link-lib=dylib=stdc++");
    println!("cargo:rustc-link-lib=dylib=crypto");
    println!("cargo:rustc-link-lib=dylib=z");
    println!("cargo:rerun-if-changed=cpp/fvbridge.cpp");
    println!("cargo:rerun-if-env-changed=FV_DIR");
    println!("cargo:rerun-if-env-changed=FV_BUILD");
    println!("cargo:rerun-if-changed={fv_build}/libforevervalidator_core.a");
    println!("cargo:rustc-check-cfg=cfg(asbridge)");
    println!("cargo:rerun-if-env-changed=AS_SDK");
    println!("cargo:rerun-if-changed=cpp/asbridge.cpp");
    // Optional: AS_SDK = an AngelScript SDK (angelcode.com, the folder holding sdk/) whose
    // sdk/angelscript/lib/libangelscript.a is built (make in sdk/angelscript/projects/gnuc).
    // Enables `plugin-check`, which runs the TMInterface overlay plugin outside the game.
    if let Ok(sdk) = env::var("AS_SDK") {
        let inc = format!("{sdk}/sdk/angelscript/include");
        let addon = format!("{sdk}/sdk/add_on");
        let srcs = [
            "cpp/asbridge.cpp".to_string(),
            format!("{addon}/scriptstdstring/scriptstdstring.cpp"),
            format!("{addon}/scriptstdstring/scriptstdstring_utils.cpp"),
            format!("{addon}/scriptarray/scriptarray.cpp"),
            format!("{addon}/scriptbuilder/scriptbuilder.cpp"),
            format!("{addon}/scripthelper/scripthelper.cpp"),
        ];
        let mut objs = Vec::new();
        for (i, src) in srcs.iter().enumerate() {
            let o = out.join(format!("asb{i}.o"));
            let status = Command::new(&cxx)
                .args(["-O2", "-std=c++17", "-fPIC", "-c"])
                .arg(src)
                .arg("-o")
                .arg(&o)
                .arg(format!("-I{inc}"))
                .arg(format!("-I{addon}"))
                .status()
                .expect("running the C++ compiler");
            assert!(status.success(), "compiling {src} failed");
            objs.push(o);
        }
        let alib = out.join("libasbridge.a");
        let _ = std::fs::remove_file(&alib);
        let status = Command::new("ar").arg("rcs").arg(&alib).args(&objs).status().expect("running ar");
        assert!(status.success(), "archiving libasbridge.a failed");
        println!("cargo:rustc-link-lib=static=asbridge");
        println!("cargo:rustc-link-search=native={sdk}/sdk/angelscript/lib");
        println!("cargo:rustc-link-lib=static=angelscript");
        println!("cargo:rustc-cfg=asbridge");
    }
}
