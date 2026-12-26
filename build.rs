fn main() {
    println!("cargo:rerun-if-changed=moon.ico");
    winresource::WindowsResource::new()
        .set_icon("moon.ico")
        .set("ProductName", "Sleep Shader")
        .set("FileDescription", "Sleep Shader")
        // Says outright that no admin rights are needed, so Windows doesn't guess from the word "Setup".
        .set_manifest(r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
</assembly>"#)
        .compile()
        .unwrap();
}
