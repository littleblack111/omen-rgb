fn main() {
    println!("cargo:rerun-if-changed=csrc/omen_light.cc");
    println!("cargo:rerun-if-changed=csrc/omen_light.h");

    pkg_config::Config::new()
        .probe("hidapi-libusb")
        .expect("hidapi-libusb not found; install libhidapi-dev and pkg-config");

    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .warnings(true)
        .include("csrc")
        .file("csrc/omen_light.cc")
        .compile("omen_light");
}
