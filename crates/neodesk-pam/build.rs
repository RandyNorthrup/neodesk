//! Links `libpam` for `neodesk-pam` and its `pam_neodesk_pin.so` PAM module.

fn main() {
    println!("cargo:rustc-link-lib=pam");
}
