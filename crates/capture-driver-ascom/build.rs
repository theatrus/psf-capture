//! Embed the two small Windows driver hosts. A native build only needs
//! the C# compiler shipped with .NET Framework and never loads ASCOM.
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=host");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let compiler =
        PathBuf::from(std::env::var_os("WINDIR").expect("Build the Windows hosts on Windows"))
            .join("Microsoft.NET/Framework/v4.0.30319/csc.exe");
    for platform in ["x86", "x64"] {
        for bench in [false, true] {
            let name = if bench { "fixture" } else { "ascom" };
            let path = out.join(format!("{name}-{platform}.exe"));
            let mut csc = Command::new(&compiler);
            csc.args([
                "/nologo",
                "/target:exe",
                "/optimize+",
                "/warnaserror+",
                "/utf8output",
                "/codepage:65001",
                "/reference:System.Web.Extensions.dll",
                "/reference:System.Windows.Forms.dll",
            ])
            .arg(format!("/platform:{platform}"))
            .arg(format!("/out:{}", path.display()))
            .arg(r"host\Host.cs");
            if bench {
                csc.args(["/define:FIXTURE", r"host\Fixture.cs"]);
            }
            let built = csc.output().expect("Run the .NET Framework C# compiler");
            assert!(
                built.status.success(),
                "C# driver host: {}{}",
                String::from_utf8_lossy(&built.stdout),
                String::from_utf8_lossy(&built.stderr)
            );
        }
    }
}
