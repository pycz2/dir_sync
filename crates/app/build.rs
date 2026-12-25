//! Gives the Windows program its icon and description.

fn main() {
    println!("cargo::rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        resource.set("ProductName", "Dir Sync");
        resource.set("FileDescription", "Dir Sync");
        resource.compile().expect("the resource compiler works");
    }
}
