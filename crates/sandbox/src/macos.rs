//! Seatbelt, by the program that comes with the system. The function that a
//! process could call itself is C, and both are equally deprecated.

use crate::Error;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Whatever is not here is denied. Libraries of the system are read when the
/// program starts, and some of what it calls asks which processor there is.
/// Other values of the system tell about other programs. Fonts that the system
/// downloads are in folders whose names have to be found. New code has to be
/// denied by its name, and the signature of the application counts as well.
const PROFILE: &str = r#"(version 1)
(deny default)
(deny dynamic-code-generation)
(allow process-exec* (literal (param "PROGRAM")))
(allow process-info* (target self))
(allow signal (target self))
(allow file-read* (literal "/") (literal (param "PROGRAM"))
  (subpath "/usr/lib") (subpath "/System/Library/Frameworks") (subpath "/System/Library/PrivateFrameworks")
  (subpath "/System/Volumes/Preboot/Cryptexes")
  (literal "/System/Library/AssetsV2")
  (literal "/dev/null") (literal "/dev/random") (literal "/dev/urandom"))
(allow file-write-data (literal "/dev/null"))
(allow sysctl-read (sysctl-name-prefix "hw.")
  (sysctl-name "kern.argmax") (sysctl-name "kern.osproductversion") (sysctl-name "kern.osrelease")
  (sysctl-name "kern.ostype") (sysctl-name "kern.osvariant_status") (sysctl-name "kern.osversion")
  (sysctl-name "kern.usrstack64") (sysctl-name "kern.version") (sysctl-name "sysctl.proc_translated"))
"#;

/// What the process that decodes films and sound gets as well. Pages get none of it.
///
/// - The system decodes H.264 in a service of its own, which gives pictures back in
///   memory of the driver `IOSurface`. That wants to know the application, and some
///   of it whether the computer is a virtual one.
/// - It decodes AAC in this process, and the service knows where the decoder is.
///
/// Everyone can read these files, and they are the same on all computers.
const DECODERS: &str = r#"
(allow mach-lookup (xpc-service-name "com.apple.coremedia.videodecoder")
  (global-name "com.apple.audio.AudioComponentRegistrar"))
(allow iokit-open (iokit-user-client-class "IOSurfaceRootUserClient"))
(allow file-read* (subpath "/System/Library/Video/Plug-Ins")
  (subpath "/System/Library/Components/AudioCodecs.component"))
(allow file-read-metadata (literal (param "APPLICATION")))
(allow sysctl-read (sysctl-name "kern.hv_vmm_present"))
"#;

pub fn command(program: &Path, paths: &[PathBuf]) -> std::io::Result<Command> {
    start(program, paths, "", None)
}

pub fn decoders(program: &Path) -> std::io::Result<Command> {
    let program = program.canonicalize()?;
    let folder = program.parent().unwrap_or(&program);
    // `Spook.app/Contents/MacOS/Spook`, or just a program.
    let bundle = folder.ancestors().find(|path| path.extension().is_some_and(|kind| kind == "app"));
    let application = bundle.unwrap_or(folder);
    start(&program, &[], DECODERS, Some(application))
}

fn start(
    program: &Path,
    paths: &[PathBuf],
    more: &str,
    application: Option<&Path>,
) -> std::io::Result<Command> {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    let mut profile = PROFILE.to_owned() + more;
    // Paths are values and not part of the profile, so they can have any name. The
    // system compares them with where files really are.
    let program = program.canonicalize()?;
    command.arg("-D").arg(value("PROGRAM", &program));
    if let Some(application) = application {
        command.arg("-D").arg(value("APPLICATION", application));
    }
    let there = paths.iter().filter_map(|path| path.canonicalize().ok());
    for (index, path) in there.enumerate() {
        let name = format!("PATH{index}");
        command.arg("-D").arg(value(&name, &path));
        profile += &format!("(allow file-read* (subpath (param \"{name}\")))\n");
    }
    command.arg("-p").arg(profile).arg(program);
    Ok(command)
}

fn value(name: &str, path: &Path) -> std::ffi::OsString {
    let mut value = std::ffi::OsString::from(format!("{name}="));
    value.push(path);
    value
}

/// Whether this process was started like that. Everyone else sees this folder.
pub fn check() -> Result<(), Error> {
    match std::fs::read_dir("/Users") {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(()),
        _ => Err(Error("the process was not started in one".to_owned())),
    }
}
